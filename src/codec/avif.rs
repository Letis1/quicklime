use std::borrow::Cow;
use std::io::Cursor;
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};
use std::time::Duration;

use rav1d::Dav1dResult;
use rav1d::include::dav1d::data::Dav1dData;
use rav1d::include::dav1d::dav1d::{Dav1dContext, Dav1dSettings};
use rav1d::include::dav1d::headers::{
    DAV1D_MC_BT470BG, DAV1D_MC_BT601, DAV1D_MC_BT709, DAV1D_MC_BT2020_CL, DAV1D_MC_BT2020_NCL,
    DAV1D_MC_FCC, DAV1D_MC_IDENTITY, DAV1D_MC_SMPTE_YCGCO, DAV1D_MC_SMPTE240, DAV1D_MC_UNKNOWN,
    DAV1D_PIXEL_LAYOUT_I400, DAV1D_PIXEL_LAYOUT_I420, DAV1D_PIXEL_LAYOUT_I422,
    DAV1D_PIXEL_LAYOUT_I444, Dav1dSequenceHeader,
};
use rav1d::include::dav1d::picture::Dav1dPicture;
use rav1d::src::lib::{
    dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings, dav1d_get_picture,
    dav1d_open, dav1d_picture_unref, dav1d_send_data,
};
use yuv::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

use super::color::{CicpColorInfo, OutputColorProfile, SourceColorProfile, compile_rgba_transform};
use super::metadata::ImageMetadata;
use super::{DecodeBudgets, DecodedFrame, DecodedImage, LoopCount, check_frame_byte_limit};

struct DecodedPicture(Dav1dPicture);

impl Drop for DecodedPicture {
    fn drop(&mut self) {
        // SAFETY: `self.0` was populated by `dav1d_get_picture` or default-initialized.
        unsafe { dav1d_picture_unref(Some(NonNull::from(&mut self.0))) };
    }
}

struct Dav1dDataGuard(Dav1dData);

impl Drop for Dav1dDataGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized by `Default` or `dav1d_data_create`.
        unsafe { dav1d_data_unref(Some(NonNull::from(&mut self.0))) };
    }
}

struct Rav1dDecoder {
    ctx: Option<Dav1dContext>,
}

impl Rav1dDecoder {
    fn new() -> Result<Self, String> {
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .clamp(1, 16);
        let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
        // SAFETY: `settings` is a valid out-pointer for `dav1d_default_settings`.
        unsafe { dav1d_default_settings(NonNull::from(&mut settings).cast()) };
        // SAFETY: `dav1d_default_settings` initialized all fields.
        let settings = unsafe { settings.assume_init_mut() };
        settings.n_threads = threads as _;
        settings.max_frame_delay = 1;
        settings.apply_grain = 1;

        let mut ctx = None;
        // SAFETY: `ctx` and `settings` are valid references for `dav1d_open`.
        let res =
            unsafe { dav1d_open(Some(NonNull::from(&mut ctx)), Some(NonNull::from(settings))) };
        check_dav1d(res, "dav1d_open")?;
        Ok(Self { ctx })
    }

    fn decode_frame(&mut self, av1_data: &[u8]) -> Result<DecodedPicture, String> {
        let ctx = self.ctx.ok_or_else(|| "AV1 decoder closed".to_owned())?;
        let mut data = Dav1dDataGuard(Dav1dData::default());

        // SAFETY: `data.0` is valid and `av1_data.len()` bytes are copied into the created buffer.
        let buf = unsafe { dav1d_data_create(Some(NonNull::from(&mut data.0)), av1_data.len()) };
        let Some(buf) = NonNull::new(buf) else {
            return Err("AVIF decode failed: out of memory".to_owned());
        };
        // SAFETY: `dav1d_data_create` allocated `av1_data.len()` writable bytes at `buf`.
        unsafe { ptr::copy_nonoverlapping(av1_data.as_ptr(), buf.as_ptr(), av1_data.len()) };

        let mut last_pic: Option<DecodedPicture> = None;
        loop {
            // SAFETY: `ctx` and `data.0` are valid.
            let res = unsafe { dav1d_send_data(Some(ctx), Some(NonNull::from(&mut data.0))) };
            if res.0 == 0 {
                break;
            }
            let mut pending = DecodedPicture(Dav1dPicture::default());
            // SAFETY: `ctx` and `pending.0` are valid.
            let drain =
                unsafe { dav1d_get_picture(Some(ctx), Some(NonNull::from(&mut pending.0))) };
            if drain.0 != 0 {
                check_dav1d(res, "dav1d_send_data")?;
            }
            last_pic = Some(pending);
        }

        // Layered AV1 items yield one picture per layer; keep only the final complete picture.
        loop {
            let mut pic = DecodedPicture(Dav1dPicture::default());
            // SAFETY: `ctx` and `pic.0` are valid.
            let res = unsafe { dav1d_get_picture(Some(ctx), Some(NonNull::from(&mut pic.0))) };
            if res.0 != 0 {
                if let Some(final_pic) = last_pic {
                    return Ok(final_pic);
                }
                check_dav1d(res, "dav1d_get_picture")?;
                return Err("AVIF decode failed: no frame produced".to_owned());
            }
            last_pic = Some(pic);
        }
    }
}

impl Drop for Rav1dDecoder {
    fn drop(&mut self) {
        // SAFETY: `self.ctx` was opened by `dav1d_open` or is `None`.
        unsafe { dav1d_close(Some(NonNull::from(&mut self.ctx))) };
    }
}

fn check_dav1d(res: Dav1dResult, op: &str) -> Result<(), String> {
    if res.0 == 0 {
        Ok(())
    } else {
        Err(format!(
            "AVIF decode failed ({op} error {})",
            res.0.unsigned_abs()
        ))
    }
}

#[derive(Clone, Copy)]
enum ChromaSubsampling {
    Mono,
    Cs420,
    Cs422,
    Cs444,
}

#[derive(Clone, Copy)]
enum ColorConversion {
    Identity,
    YCgCo,
    Matrix(YuvStandardMatrix),
}

fn picture_dimensions(pic: &Dav1dPicture) -> Result<(u32, u32), String> {
    let w = u32::try_from(pic.p.w)
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| "AVIF decoded invalid width".to_owned())?;
    let h = u32::try_from(pic.p.h)
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| "AVIF decoded invalid height".to_owned())?;
    Ok((w, h))
}

fn picture_layout(pic: &Dav1dPicture) -> Result<ChromaSubsampling, String> {
    match pic.p.layout {
        DAV1D_PIXEL_LAYOUT_I400 => Ok(ChromaSubsampling::Mono),
        DAV1D_PIXEL_LAYOUT_I420 => Ok(ChromaSubsampling::Cs420),
        DAV1D_PIXEL_LAYOUT_I422 => Ok(ChromaSubsampling::Cs422),
        DAV1D_PIXEL_LAYOUT_I444 => Ok(ChromaSubsampling::Cs444),
        _ => Err("AVIF unsupported pixel layout".to_owned()),
    }
}

fn picture_seq_hdr(pic: &Dav1dPicture) -> Option<&Dav1dSequenceHeader> {
    // SAFETY: `dav1d_get_picture` populates `seq_hdr` with a live header pointer for the picture's lifetime.
    pic.seq_hdr.map(|p| unsafe { p.as_ref() })
}

fn picture_range(pic: &Dav1dPicture) -> YuvRange {
    if picture_seq_hdr(pic).is_some_and(|hdr| hdr.color_range != 0) {
        YuvRange::Full
    } else {
        YuvRange::Limited
    }
}

fn picture_conversion(pic: &Dav1dPicture) -> Result<ColorConversion, String> {
    let Some(hdr) = picture_seq_hdr(pic) else {
        return Ok(ColorConversion::Matrix(YuvStandardMatrix::Bt601));
    };
    match hdr.mtrx {
        DAV1D_MC_IDENTITY => Ok(ColorConversion::Identity),
        DAV1D_MC_SMPTE_YCGCO => Ok(ColorConversion::YCgCo),
        DAV1D_MC_BT709 => Ok(ColorConversion::Matrix(YuvStandardMatrix::Bt709)),
        DAV1D_MC_FCC => Ok(ColorConversion::Matrix(YuvStandardMatrix::Fcc)),
        DAV1D_MC_BT470BG | DAV1D_MC_BT601 | DAV1D_MC_UNKNOWN => {
            Ok(ColorConversion::Matrix(YuvStandardMatrix::Bt601))
        }
        DAV1D_MC_SMPTE240 => Ok(ColorConversion::Matrix(YuvStandardMatrix::Smpte240)),
        DAV1D_MC_BT2020_NCL | DAV1D_MC_BT2020_CL => {
            Ok(ColorConversion::Matrix(YuvStandardMatrix::Bt2020))
        }
        other => Err(format!("AVIF unsupported matrix coefficients ({other})")),
    }
}

fn plane_dims(
    w: u32,
    h: u32,
    plane_idx: usize,
    layout: ChromaSubsampling,
) -> Result<(usize, usize), String> {
    let (ss_hor, ss_ver) = match (plane_idx != 0, layout) {
        (false, _) | (true, ChromaSubsampling::Cs444) => (0u8, 0u8),
        (true, ChromaSubsampling::Cs420) => (1, 1),
        (true, ChromaSubsampling::Cs422) => (1, 0),
        (true, ChromaSubsampling::Mono) => return Err("AVIF unexpected chroma plane".to_owned()),
    };
    let pw = (w as usize + usize::from(ss_hor)) >> ss_hor;
    let ph = (h as usize + usize::from(ss_ver)) >> ss_ver;
    if pw == 0 || ph == 0 {
        return Err("AVIF empty plane dimensions".to_owned());
    }
    Ok((pw, ph))
}

fn plane_u8(
    pic: &Dav1dPicture,
    plane_idx: usize,
    layout: ChromaSubsampling,
) -> Result<(&[u8], u32), String> {
    let (w, h) = picture_dimensions(pic)?;
    let (pw, ph) = plane_dims(w, h, plane_idx, layout)?;
    let ptr = pic.data[plane_idx].ok_or_else(|| "AVIF missing pixel plane".to_owned())?;
    let stride_bytes = pic.stride[usize::from(plane_idx != 0)];
    let stride = usize::try_from(stride_bytes)
        .ok()
        .filter(|&s| s >= pw)
        .ok_or_else(|| "AVIF invalid plane stride".to_owned())?;
    let len = stride
        .checked_mul(ph)
        .ok_or_else(|| "AVIF plane length overflow".to_owned())?;
    let stride_u32 = u32::try_from(stride).map_err(|_| "AVIF stride exceeds u32".to_owned())?;
    // SAFETY: `rav1d` allocates `stride * ph` bytes per plane for the picture's lifetime.
    let slice = unsafe { std::slice::from_raw_parts(ptr.as_ptr().cast::<u8>(), len) };
    Ok((slice, stride_u32))
}

fn plane_u16<'a>(
    pic: &'a Dav1dPicture,
    plane_idx: usize,
    layout: ChromaSubsampling,
) -> Result<(Cow<'a, [u16]>, u32), String> {
    let (w, h) = picture_dimensions(pic)?;
    let (pw, ph) = plane_dims(w, h, plane_idx, layout)?;
    let ptr = pic.data[plane_idx].ok_or_else(|| "AVIF missing pixel plane".to_owned())?;
    let stride_bytes = pic.stride[usize::from(plane_idx != 0)];
    let stride_b = usize::try_from(stride_bytes)
        .ok()
        .filter(|&s| s.is_multiple_of(2))
        .ok_or_else(|| "AVIF invalid 16-bit plane stride".to_owned())?;
    let stride_elems = stride_b / 2;
    if stride_elems < pw {
        return Err("AVIF 16-bit plane stride smaller than width".to_owned());
    }
    let elem_count = stride_elems
        .checked_mul(ph)
        .ok_or_else(|| "AVIF plane length overflow".to_owned())?;
    let stride_u32 =
        u32::try_from(stride_elems).map_err(|_| "AVIF stride exceeds u32".to_owned())?;
    // SAFETY: `rav1d` allocates `stride_b * ph` bytes per plane for the picture's lifetime.
    let raw_pairs =
        unsafe { std::slice::from_raw_parts(ptr.as_ptr().cast::<[u8; 2]>(), elem_count) };
    let samples = match bytemuck::try_cast_slice(bytemuck::cast_slice::<[u8; 2], u8>(raw_pairs)) {
        Ok(aligned) => Cow::Borrowed(aligned),
        Err(_) => Cow::Owned(raw_pairs.iter().map(|b| u16::from_ne_bytes(*b)).collect()),
    };
    Ok((samples, stride_u32))
}

fn expand_luma_u8(v: u8, range: YuvRange) -> u8 {
    match range {
        YuvRange::Full => v,
        YuvRange::Limited => {
            let clamped = u16::from(v).saturating_sub(16).min(219);
            ((clamped * 255 + 109) / 219) as u8
        }
    }
}

fn expand_luma_to_u8(v: u16, bpc: u8, range: YuvRange) -> u8 {
    let bits = u32::from(bpc);
    let (min, span) = match range {
        YuvRange::Full => (0u32, (1u32 << bits) - 1),
        YuvRange::Limited => (16u32 << (bits - 8), 219u32 << (bits - 8)),
    };
    let clamped = u32::from(v).saturating_sub(min).min(span);
    ((clamped * 255 + span / 2) / span) as u8
}

fn picture_to_rgba8(
    pic: &Dav1dPicture,
    budgets: DecodeBudgets,
) -> Result<(u32, u32, Vec<u8>), String> {
    let (w, h) = picture_dimensions(pic)?;
    let rgba_len = check_frame_byte_limit(w, h, budgets.max_single_frame)?;
    let layout = picture_layout(pic)?;
    let range = picture_range(pic);
    let conv = picture_conversion(pic)?;
    let bpc = u8::try_from(pic.p.bpc).map_err(|_| "AVIF invalid bit depth".to_owned())?;

    if bpc == 8 {
        let mut rgba = vec![255u8; rgba_len];
        if matches!(layout, ChromaSubsampling::Mono) {
            let (y, y_stride) = plane_u8(pic, 0, layout)?;
            let stride = y_stride as usize;
            for (row_idx, row_dst) in rgba.chunks_exact_mut(w as usize * 4).enumerate() {
                let row_src = &y[row_idx * stride..row_idx * stride + w as usize];
                for (px, &lum) in row_dst.as_chunks_mut::<4>().0.iter_mut().zip(row_src) {
                    let g = expand_luma_u8(lum, range);
                    *px = [g, g, g, 255];
                }
            }
            return Ok((w, h, rgba));
        }

        let (y_plane, y_stride) = plane_u8(pic, 0, layout)?;
        let (u_plane, u_stride) = plane_u8(pic, 1, layout)?;
        let (v_plane, v_stride) = plane_u8(pic, 2, layout)?;
        let planar = YuvPlanarImage {
            y_plane,
            y_stride,
            u_plane,
            u_stride,
            v_plane,
            v_stride,
            width: w,
            height: h,
        };
        let dst_stride = w * 4;
        let res = match (conv, layout) {
            (ColorConversion::Identity, ChromaSubsampling::Cs444) => {
                yuv::gbr_to_rgba(&planar, &mut rgba, dst_stride, range)
            }
            (ColorConversion::Identity, _) => {
                return Err("AVIF identity matrix requires 4:4:4 sampling".to_owned());
            }
            (ColorConversion::YCgCo, ChromaSubsampling::Cs420) => {
                yuv::ycgco420_to_rgba(&planar, &mut rgba, dst_stride, range)
            }
            (ColorConversion::YCgCo, ChromaSubsampling::Cs422) => {
                yuv::ycgco422_to_rgba(&planar, &mut rgba, dst_stride, range)
            }
            (ColorConversion::YCgCo, ChromaSubsampling::Cs444) => {
                yuv::ycgco444_to_rgba(&planar, &mut rgba, dst_stride, range)
            }
            (ColorConversion::Matrix(m), ChromaSubsampling::Cs420) => {
                yuv::yuv420_to_rgba(&planar, &mut rgba, dst_stride, range, m)
            }
            (ColorConversion::Matrix(m), ChromaSubsampling::Cs422) => {
                yuv::yuv422_to_rgba(&planar, &mut rgba, dst_stride, range, m)
            }
            (ColorConversion::Matrix(m), ChromaSubsampling::Cs444) => {
                yuv::yuv444_to_rgba(&planar, &mut rgba, dst_stride, range, m)
            }
            (_, ChromaSubsampling::Mono) => unreachable!(),
        };
        res.map_err(|err| format!("AVIF YUV conversion failed: {err}"))?;
        return Ok((w, h, rgba));
    }

    if bpc != 10 && bpc != 12 {
        return Err(format!("AVIF unsupported bit depth: {bpc}"));
    }

    if matches!(layout, ChromaSubsampling::Mono) {
        let (y, y_stride) = plane_u16(pic, 0, layout)?;
        let stride = y_stride as usize;
        let mut rgba = vec![255u8; rgba_len];
        for (row_idx, row_dst) in rgba.chunks_exact_mut(w as usize * 4).enumerate() {
            let row_src = &y[row_idx * stride..row_idx * stride + w as usize];
            for (px, &lum) in row_dst.as_chunks_mut::<4>().0.iter_mut().zip(row_src) {
                let g = expand_luma_to_u8(lum, bpc, range);
                *px = [g, g, g, 255];
            }
        }
        return Ok((w, h, rgba));
    }

    let (y_plane, y_stride) = plane_u16(pic, 0, layout)?;
    let (u_plane, u_stride) = plane_u16(pic, 1, layout)?;
    let (v_plane, v_stride) = plane_u16(pic, 2, layout)?;
    let planar = YuvPlanarImage {
        y_plane: y_plane.as_ref(),
        y_stride,
        u_plane: u_plane.as_ref(),
        u_stride,
        v_plane: v_plane.as_ref(),
        v_stride,
        width: w,
        height: h,
    };
    let mut rgba16 = vec![0u16; rgba_len];
    let dst_stride = w * 4;
    let res = match (conv, layout, bpc) {
        (ColorConversion::Identity, ChromaSubsampling::Cs444, 10) => {
            yuv::gb10_to_rgba10(&planar, &mut rgba16, dst_stride, range)
        }
        (ColorConversion::Identity, ChromaSubsampling::Cs444, 12) => {
            yuv::gb12_to_rgba12(&planar, &mut rgba16, dst_stride, range)
        }
        (ColorConversion::Identity, _, _) => {
            return Err("AVIF identity matrix requires 4:4:4 sampling".to_owned());
        }
        (ColorConversion::YCgCo, ChromaSubsampling::Cs420, 10) => {
            yuv::icgc010_to_rgba10(&planar, &mut rgba16, dst_stride, range)
        }
        (ColorConversion::YCgCo, ChromaSubsampling::Cs422, 10) => {
            yuv::icgc210_to_rgba10(&planar, &mut rgba16, dst_stride, range)
        }
        (ColorConversion::YCgCo, ChromaSubsampling::Cs444, 10) => {
            yuv::icgc410_to_rgba10(&planar, &mut rgba16, dst_stride, range)
        }
        (ColorConversion::YCgCo, ChromaSubsampling::Cs420, 12) => {
            yuv::icgc012_to_rgba12(&planar, &mut rgba16, dst_stride, range)
        }
        (ColorConversion::YCgCo, ChromaSubsampling::Cs422, 12) => {
            yuv::icgc212_to_rgba12(&planar, &mut rgba16, dst_stride, range)
        }
        (ColorConversion::YCgCo, ChromaSubsampling::Cs444, 12) => {
            yuv::icgc412_to_rgba12(&planar, &mut rgba16, dst_stride, range)
        }
        (ColorConversion::Matrix(m), ChromaSubsampling::Cs420, 10) => {
            yuv::i010_to_rgba10(&planar, &mut rgba16, dst_stride, range, m)
        }
        (ColorConversion::Matrix(m), ChromaSubsampling::Cs422, 10) => {
            yuv::i210_to_rgba10(&planar, &mut rgba16, dst_stride, range, m)
        }
        (ColorConversion::Matrix(m), ChromaSubsampling::Cs444, 10) => {
            yuv::i410_to_rgba10(&planar, &mut rgba16, dst_stride, range, m)
        }
        (ColorConversion::Matrix(m), ChromaSubsampling::Cs420, 12) => {
            yuv::i012_to_rgba12(&planar, &mut rgba16, dst_stride, range, m)
        }
        (ColorConversion::Matrix(m), ChromaSubsampling::Cs422, 12) => {
            yuv::i212_to_rgba12(&planar, &mut rgba16, dst_stride, range, m)
        }
        (ColorConversion::Matrix(m), ChromaSubsampling::Cs444, 12) => {
            yuv::i412_to_rgba12(&planar, &mut rgba16, dst_stride, range, m)
        }
        (_, ChromaSubsampling::Mono, _) => unreachable!(),
        (_, _, _) => unreachable!(),
    };
    res.map_err(|err| format!("AVIF YUV conversion failed: {err}"))?;

    let shift = bpc - 8;
    let mut rgba = Vec::with_capacity(rgba_len);
    for (idx, sample) in rgba16.into_iter().enumerate() {
        if idx % 4 == 3 {
            rgba.push(255);
        } else {
            rgba.push((sample >> shift).min(255) as u8);
        }
    }
    Ok((w, h, rgba))
}

fn apply_alpha_plane(
    alpha_pic: &Dav1dPicture,
    w: u32,
    h: u32,
    rgba: &mut [u8],
    premultiplied_alpha: bool,
) -> Result<(), String> {
    let (aw, ah) = picture_dimensions(alpha_pic)?;
    if aw != w || ah != h {
        return Err("AVIF alpha dimensions mismatch primary image".to_owned());
    }
    let layout = picture_layout(alpha_pic)?;
    let range = picture_range(alpha_pic);
    let bpc =
        u8::try_from(alpha_pic.p.bpc).map_err(|_| "AVIF invalid alpha bit depth".to_owned())?;

    if bpc == 8 {
        let (y, y_stride) = plane_u8(alpha_pic, 0, layout)?;
        let stride = y_stride as usize;
        for (row_idx, row_dst) in rgba.chunks_exact_mut(w as usize * 4).enumerate() {
            let row_src = &y[row_idx * stride..row_idx * stride + w as usize];
            for (px, &a) in row_dst.as_chunks_mut::<4>().0.iter_mut().zip(row_src) {
                px[3] = expand_luma_u8(a, range);
            }
        }
    } else if bpc == 10 || bpc == 12 {
        let (y, y_stride) = plane_u16(alpha_pic, 0, layout)?;
        let stride = y_stride as usize;
        for (row_idx, row_dst) in rgba.chunks_exact_mut(w as usize * 4).enumerate() {
            let row_src = &y[row_idx * stride..row_idx * stride + w as usize];
            for (px, &a) in row_dst.as_chunks_mut::<4>().0.iter_mut().zip(row_src) {
                px[3] = expand_luma_to_u8(a, bpc, range);
            }
        }
    } else {
        return Err(format!("AVIF unsupported alpha bit depth: {bpc}"));
    }

    if premultiplied_alpha {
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
    Ok(())
}

struct IsoBox<'a> {
    kind: [u8; 4],
    payload: &'a [u8],
}

fn iter_iso_boxes(mut data: &[u8]) -> impl Iterator<Item = IsoBox<'_>> {
    std::iter::from_fn(move || {
        if data.len() < 8 {
            data = &[];
            return None;
        }
        let size32 = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let kind: [u8; 4] = [data[4], data[5], data[6], data[7]];
        let (header, total_size) = if size32 == 1 {
            if data.len() < 16 {
                data = &[];
                return None;
            }
            let size64 = u64::from_be_bytes([
                data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
            ]);
            let Ok(total) = usize::try_from(size64) else {
                data = &[];
                return None;
            };
            (16usize, total)
        } else if size32 == 0 {
            (8usize, data.len())
        } else {
            (8usize, size32)
        };
        if total_size < header || total_size > data.len() {
            data = &[];
            return None;
        }
        let payload = &data[header..total_size];
        data = &data[total_size..];
        Some(IsoBox { kind, payload })
    })
}

#[derive(Clone)]
enum IpcoProperty<'a> {
    Irot(u8),
    Imir(u8),
    ColrIcc(&'a [u8]),
    ColrCicp(CicpColorInfo),
    Other,
}

#[derive(Default)]
struct AvifProperties<'a> {
    rotation: Option<u8>,
    mirror: Option<u8>,
    icc_profile: Option<&'a [u8]>,
    cicp: Option<CicpColorInfo>,
}

fn parse_colr_box(payload: &[u8]) -> Option<IpcoProperty<'_>> {
    if payload.len() < 4 {
        return None;
    }
    match &payload[0..4] {
        b"prof" | b"rICC" if payload.len() > 4 => Some(IpcoProperty::ColrIcc(&payload[4..])),
        b"nclx" if payload.len() >= 11 => {
            let color_primaries = u16::from_be_bytes([payload[4], payload[5]]);
            let transfer_characteristics = u16::from_be_bytes([payload[6], payload[7]]);
            let matrix_coefficients = u16::from_be_bytes([payload[8], payload[9]]);
            let full_range = (payload[10] & 0x80) != 0;
            Some(IpcoProperty::ColrCicp(CicpColorInfo {
                color_primaries: u8::try_from(color_primaries).ok()?,
                transfer_characteristics: u8::try_from(transfer_characteristics).ok()?,
                matrix_coefficients: u8::try_from(matrix_coefficients).ok()?,
                full_range,
            }))
        }
        _ => None,
    }
}

fn parse_avif_properties(bytes: &[u8]) -> AvifProperties<'_> {
    let Some(meta) = iter_iso_boxes(bytes).find(|b| &b.kind == b"meta") else {
        return AvifProperties::default();
    };
    if meta.payload.len() < 4 {
        return AvifProperties::default();
    }
    let meta_body = &meta.payload[4..];

    let mut primary_item_id: Option<u32> = None;
    let mut ipco_props: Vec<IpcoProperty<'_>> = Vec::new();
    let mut ipma_bytes: Vec<&[u8]> = Vec::new();

    for child in iter_iso_boxes(meta_body) {
        match &child.kind {
            b"pitm" => {
                if child.payload.len() >= 6 && child.payload[0] == 0 {
                    primary_item_id = Some(u32::from(u16::from_be_bytes([
                        child.payload[4],
                        child.payload[5],
                    ])));
                } else if child.payload.len() >= 8 && child.payload[0] == 1 {
                    primary_item_id = Some(u32::from_be_bytes([
                        child.payload[4],
                        child.payload[5],
                        child.payload[6],
                        child.payload[7],
                    ]));
                }
            }
            b"iprp" => {
                for sub in iter_iso_boxes(child.payload) {
                    match &sub.kind {
                        b"ipco" => {
                            for prop in iter_iso_boxes(sub.payload) {
                                let entry = match &prop.kind {
                                    b"irot" if !prop.payload.is_empty() => {
                                        IpcoProperty::Irot(prop.payload[0] & 0x03)
                                    }
                                    b"imir" if !prop.payload.is_empty() => {
                                        IpcoProperty::Imir(prop.payload[0] & 0x01)
                                    }
                                    b"colr" => {
                                        parse_colr_box(prop.payload).unwrap_or(IpcoProperty::Other)
                                    }
                                    _ => IpcoProperty::Other,
                                };
                                ipco_props.push(entry);
                            }
                        }
                        b"ipma" => ipma_bytes.push(sub.payload),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    let mut out = AvifProperties::default();
    if let Some(target_id) = primary_item_id {
        for ipma in ipma_bytes {
            parse_ipma_associations(ipma, target_id, &ipco_props, &mut out);
        }
    }
    // If no `colr` box was explicitly associated via `ipma`, check top-level `ipco` entries.
    if out.icc_profile.is_none() && out.cicp.is_none() {
        for prop in &ipco_props {
            match *prop {
                IpcoProperty::ColrIcc(icc) if out.icc_profile.is_none() => {
                    out.icc_profile = Some(icc);
                }
                IpcoProperty::ColrCicp(cicp) if out.cicp.is_none() => {
                    out.cicp = Some(cicp);
                }
                _ => {}
            }
        }
    }
    out
}

pub(super) fn parse_avif_transforms(bytes: &[u8]) -> (Option<u8>, Option<u8>) {
    let props = parse_avif_properties(bytes);
    (props.rotation, props.mirror)
}

pub(super) fn parse_avif_color_profile(bytes: &[u8]) -> Option<SourceColorProfile> {
    let props = parse_avif_properties(bytes);
    if let Some(icc) = props.icc_profile {
        Some(SourceColorProfile::Icc(std::sync::Arc::from(icc)))
    } else {
        props.cicp.map(SourceColorProfile::Cicp)
    }
}

fn parse_ipma_associations<'a>(
    payload: &[u8],
    target_id: u32,
    ipco_props: &[IpcoProperty<'a>],
    out: &mut AvifProperties<'a>,
) {
    if payload.len() < 8 {
        return;
    }
    let version = payload[0];
    let flags_lsb = payload[3];
    let long_prop_idx = (flags_lsb & 1) != 0;
    let entry_count = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let mut pos = 8usize;

    for _ in 0..entry_count {
        let item_id = if version < 1 {
            if pos + 2 > payload.len() {
                return;
            }
            let id = u32::from(u16::from_be_bytes([payload[pos], payload[pos + 1]]));
            pos += 2;
            id
        } else {
            if pos + 4 > payload.len() {
                return;
            }
            let id = u32::from_be_bytes([
                payload[pos],
                payload[pos + 1],
                payload[pos + 2],
                payload[pos + 3],
            ]);
            pos += 4;
            id
        };

        if pos >= payload.len() {
            return;
        }
        let assoc_count = usize::from(payload[pos]);
        pos += 1;

        for _ in 0..assoc_count {
            let prop_idx = if long_prop_idx {
                if pos + 2 > payload.len() {
                    return;
                }
                let raw = u16::from_be_bytes([payload[pos], payload[pos + 1]]);
                pos += 2;
                usize::from(raw & 0x7FFF)
            } else {
                if pos >= payload.len() {
                    return;
                }
                let raw = payload[pos];
                pos += 1;
                usize::from(raw & 0x7F)
            };

            if item_id == target_id
                && let Some(prop) = prop_idx.checked_sub(1).and_then(|i| ipco_props.get(i))
            {
                match *prop {
                    IpcoProperty::Irot(angle) => out.rotation = Some(angle),
                    IpcoProperty::Imir(axis) => out.mirror = Some(axis),
                    IpcoProperty::ColrIcc(icc) => out.icc_profile = Some(icc),
                    IpcoProperty::ColrCicp(cicp) => out.cicp = Some(cicp),
                    IpcoProperty::Other => {}
                }
            }
        }
    }
}

fn picture_cicp(pic: &Dav1dPicture) -> Option<CicpColorInfo> {
    let hdr = picture_seq_hdr(pic)?;
    if hdr.color_description_present == 0 {
        return None;
    }
    let pri = u8::try_from(hdr.pri).ok()?;
    let trc = u8::try_from(hdr.trc).ok()?;
    let mtrx = u8::try_from(hdr.mtrx).ok().unwrap_or(2);
    // Skip unspecified (2) primaries/transfer so standard untagged AVIFs stay sRGB.
    if pri == 2 || trc == 2 {
        return None;
    }
    Some(CicpColorInfo {
        color_primaries: pri,
        transfer_characteristics: trc,
        matrix_coefficients: mtrx,
        full_range: hdr.color_range != 0,
    })
}

pub(super) fn decode_avif(
    bytes: &[u8],
    budgets: DecodeBudgets,
    target_profile: &OutputColorProfile,
) -> Result<DecodedImage, String> {
    let avif = avif_parse::read_avif(&mut Cursor::new(bytes))
        .map_err(|err| format!("AVIF decode failed: {err}"))?;
    if let Ok(meta) = avif.primary_item_metadata() {
        check_frame_byte_limit(
            meta.max_frame_width.get(),
            meta.max_frame_height.get(),
            budgets.max_single_frame,
        )?;
    }

    let mut decoder = Rav1dDecoder::new()?;
    let primary = decoder.decode_frame(&avif.primary_item)?;
    let bitstream_cicp = picture_cicp(&primary.0);
    let (w, h, mut rgba) = picture_to_rgba8(&primary.0, budgets)?;
    drop(primary);

    if let Some(alpha_av1) = avif.alpha_item.as_deref() {
        let alpha = decoder.decode_frame(alpha_av1)?;
        apply_alpha_plane(&alpha.0, w, h, &mut rgba, avif.premultiplied_alpha)?;
    }

    let source_color =
        parse_avif_color_profile(bytes).or_else(|| bitstream_cicp.map(SourceColorProfile::Cicp));
    compile_rgba_transform(source_color.as_ref(), target_profile).apply_in_place(&mut rgba);

    let mut frame = DecodedFrame {
        width: w,
        height: h,
        rgba,
        delay: Duration::ZERO,
    };

    let (rotation, mirror) = parse_avif_transforms(bytes);
    if let Some(angle) = rotation {
        frame = match angle {
            1 => crate::ops::rotate_90_ccw(&frame),
            2 => crate::ops::rotate_180(&frame),
            3 => crate::ops::rotate_90_cw(&frame),
            _ => frame,
        };
    }
    if let Some(axis) = mirror {
        frame = match axis {
            0 => crate::ops::flip_vertical(&frame),
            1 => crate::ops::flip_horizontal(&frame),
            _ => frame,
        };
    }

    Ok(DecodedImage {
        frames: vec![std::sync::Arc::new(frame)],
        overview: None,
        svg: None,
        format_name: "AVIF",
        loop_count: LoopCount::Finite(1),
        is_multi_page: false,
        truncated_frames: false,
        stream: None,
        metadata: ImageMetadata::default(),
        color_target: target_profile.clone(),
    })
}
