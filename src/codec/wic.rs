use std::sync::Arc;
use std::time::Duration;

use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICBitmapDecoder,
    IWICBitmapFrameDecode, IWICColorContext, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom, WICColorContextProfile, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};

use super::color::{OutputColorProfile, SourceColorProfile, compile_rgba_transform};
use super::metadata::parse_icc_description;
use super::stream::{StreamFormat, StreamingAnimationSpec};
use super::{DecodeBudgets, DecodedFrame, DecodedImage, ImageMetadata, LoopCount};

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn acquire() -> Result<Self, String> {
        // SAFETY: CoInitializeEx initializes COM for the calling thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("COM initialization failed: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired with a successful CoInitializeEx on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Worker-local WIC decoder retaining ownership of its memory stream across frame fetches.
pub(crate) struct WicStreamDecoder {
    decoder: IWICBitmapDecoder,
    factory: IWICImagingFactory,
    color_target: OutputColorProfile,
    decoder_icc: Option<Arc<[u8]>>,
    // Keep bytes and COM scope alive until after the COM decoder is released.
    _bytes: Arc<[u8]>,
    _com: ComGuard,
}

impl WicStreamDecoder {
    pub(crate) fn new(bytes: &Arc<[u8]>, color_target: OutputColorProfile) -> Result<Self, String> {
        let com = ComGuard::acquire()?;
        let owned_bytes = Arc::clone(bytes);
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|err| format!("failed to create WIC imaging factory: {err}"))?;
            let stream = factory
                .CreateStream()
                .map_err(|err| format!("failed to create WIC stream: {err}"))?;
            stream
                .InitializeFromMemory(owned_bytes.as_ref())
                .map_err(|err| format!("failed to initialize WIC stream: {err}"))?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
                .map_err(|err| format!("WIC could not decode image: {err}"))?;
            let decoder_icc = extract_decoder_icc(&factory, &decoder).map(Arc::from);
            Ok(Self {
                decoder,
                factory,
                color_target,
                decoder_icc,
                _bytes: owned_bytes,
                _com: com,
            })
        }
    }

    pub(crate) fn decode_frame(
        &self,
        index: usize,
        max_frame_bytes: usize,
    ) -> Result<DecodedFrame, String> {
        unsafe {
            let decoded = decode_single_wic_frame(
                &self.factory,
                &self.decoder,
                index as u32,
                max_frame_bytes,
                self.decoder_icc.as_ref(),
                &self.color_target,
            )?;
            Ok(decoded.frame)
        }
    }
}

/// Decodes an image buffer via Windows Imaging Component (HEIC, AVIF, WMF, EMF, RAW, etc.).
pub fn decode_with_wic(
    bytes: &[u8],
    ext_hint: Option<&str>,
    budgets: DecodeBudgets,
    target_profile: &OutputColorProfile,
) -> Result<DecodedImage, String> {
    let _com = ComGuard::acquire()?;

    // SAFETY: All COM pointers and buffers remain valid and scoped within this block.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|err| format!("failed to create WIC imaging factory: {err}"))?;

        let stream = factory
            .CreateStream()
            .map_err(|err| format!("failed to create WIC stream: {err}"))?;

        stream
            .InitializeFromMemory(bytes)
            .map_err(|err| format!("failed to initialize WIC stream: {err}"))?;

        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .map_err(|err| format!("WIC could not decode image: {err}"))?;

        let decoder_icc = extract_decoder_icc(&factory, &decoder).map(Arc::from);

        let frame_count = decoder
            .GetFrameCount()
            .map_err(|err| format!("WIC frame count query failed: {err}"))?
            .max(1);

        let first_decoded = decode_single_wic_frame(
            &factory,
            &decoder,
            0,
            budgets.max_single_frame,
            decoder_icc.as_ref(),
            target_profile,
        )?;
        let mut metadata = ImageMetadata::default();
        if let Some(icc) = first_decoded.icc.as_deref().or(decoder_icc.as_deref()) {
            metadata.icc_profile = Some(
                parse_icc_description(icc)
                    .unwrap_or_else(|| format!("Embedded ({} bytes)", icc.len())),
            );
        }

        let first = Arc::new(first_decoded.frame);
        let first_bytes = first.rgba.len();
        let format_name = wic_format_label(ext_hint);

        if frame_count > 1
            && first_bytes.saturating_mul(frame_count as usize) > budgets.max_anim_eager
        {
            return Ok(DecodedImage {
                frames: vec![first],
                overview: None,
                svg: None,
                format_name,
                loop_count: LoopCount::Infinite,
                is_multi_page: true,
                truncated_frames: false,
                metadata,
                color_target: target_profile.clone(),
                stream: Some(StreamingAnimationSpec {
                    bytes: Arc::from(bytes),
                    format: StreamFormat::Wic,
                    total_frames: frame_count as usize,
                    is_multi_page: true,
                    max_frame_bytes: budgets.max_single_frame,
                    color_source: None,
                    color_target: target_profile.clone(),
                }),
            });
        }

        let mut frames = Vec::with_capacity((frame_count as usize).min(64));
        let mut decoded_bytes = first_bytes;
        frames.push(first);
        let mut truncated_frames = false;

        for index in 1..frame_count {
            let frame = match decode_single_wic_frame(
                &factory,
                &decoder,
                index,
                budgets.max_single_frame,
                decoder_icc.as_ref(),
                target_profile,
            ) {
                Ok(decoded) => decoded.frame,
                Err(_) => {
                    truncated_frames = true;
                    break;
                }
            };

            if decoded_bytes.saturating_add(frame.rgba.len()) > budgets.max_anim_eager {
                let first_only = frames.swap_remove(0);
                return Ok(DecodedImage {
                    frames: vec![first_only],
                    overview: None,
                    svg: None,
                    format_name,
                    loop_count: LoopCount::Infinite,
                    is_multi_page: true,
                    truncated_frames: false,
                    metadata,
                    color_target: target_profile.clone(),
                    stream: Some(StreamingAnimationSpec {
                        bytes: Arc::from(bytes),
                        format: StreamFormat::Wic,
                        total_frames: frame_count as usize,
                        is_multi_page: true,
                        max_frame_bytes: budgets.max_single_frame,
                        color_source: None,
                        color_target: target_profile.clone(),
                    }),
                });
            }

            decoded_bytes += frame.rgba.len();
            frames.push(Arc::new(frame));
        }

        let is_multi_page = frames.len() > 1;
        Ok(DecodedImage {
            frames,
            overview: None,
            svg: None,
            format_name,
            loop_count: LoopCount::Infinite,
            is_multi_page,
            truncated_frames,
            metadata,
            color_target: target_profile.clone(),
            stream: None,
        })
    }
}

const MAX_WIC_ICC_BYTES: usize = 16 * 1024 * 1024;

unsafe fn read_icc_from_contexts(contexts: &[Option<IWICColorContext>]) -> Option<Vec<u8>> {
    for ctx in contexts.iter().flatten() {
        let Ok(ty) = (unsafe { ctx.GetType() }) else {
            continue;
        };
        if ty != WICColorContextProfile {
            continue;
        }
        let mut needed: u32 = 0;
        let _ = unsafe { ctx.GetProfileBytes(&mut [], &mut needed) };
        let len = needed as usize;
        if len == 0 || len > MAX_WIC_ICC_BYTES {
            continue;
        }
        let mut buf = vec![0u8; len];
        let mut actual: u32 = 0;
        if unsafe { ctx.GetProfileBytes(&mut buf, &mut actual) }.is_ok() && actual > 0 {
            buf.truncate((actual as usize).min(buf.len()));
            return Some(buf);
        }
    }
    None
}

unsafe fn extract_decoder_icc(
    factory: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
) -> Option<Vec<u8>> {
    let mut count: u32 = 0;
    if unsafe { decoder.GetColorContexts(&mut [], &mut count) }.is_err() || count == 0 {
        return None;
    }
    let count = (count as usize).min(16);
    let mut contexts = Vec::with_capacity(count);
    for _ in 0..count {
        contexts.push(unsafe { factory.CreateColorContext() }.ok());
    }
    let mut actual: u32 = 0;
    if unsafe { decoder.GetColorContexts(&mut contexts, &mut actual) }.is_err() {
        return None;
    }
    let valid = (actual as usize).min(contexts.len());
    unsafe { read_icc_from_contexts(&contexts[..valid]) }
}

unsafe fn extract_frame_icc(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
) -> Option<Vec<u8>> {
    let mut count: u32 = 0;
    if unsafe { frame.GetColorContexts(&mut [], &mut count) }.is_err() || count == 0 {
        return None;
    }
    let count = (count as usize).min(16);
    let mut contexts = Vec::with_capacity(count);
    for _ in 0..count {
        contexts.push(unsafe { factory.CreateColorContext() }.ok());
    }
    let mut actual: u32 = 0;
    if unsafe { frame.GetColorContexts(&mut contexts, &mut actual) }.is_err() {
        return None;
    }
    let valid = (actual as usize).min(contexts.len());
    unsafe { read_icc_from_contexts(&contexts[..valid]) }
}

struct WicDecodedFrame {
    frame: DecodedFrame,
    icc: Option<Arc<[u8]>>,
}

unsafe fn decode_single_wic_frame(
    factory: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
    index: u32,
    max_frame_bytes: usize,
    decoder_icc: Option<&Arc<[u8]>>,
    target_profile: &OutputColorProfile,
) -> Result<WicDecodedFrame, String> {
    let frame = unsafe { decoder.GetFrame(index) }
        .map_err(|err| format!("WIC failed to read frame {index}: {err}"))?;

    let frame_icc = unsafe { extract_frame_icc(factory, &frame) }.map(Arc::from);

    let converter = unsafe { factory.CreateFormatConverter() }
        .map_err(|err| format!("WIC failed to create format converter: {err}"))?;

    unsafe {
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppRGBA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
    }
    .map_err(|err| format!("WIC RGBA conversion failed: {err}"))?;

    let mut width = 0u32;
    let mut height = 0u32;
    unsafe { converter.GetSize(&mut width, &mut height) }
        .map_err(|err| format!("WIC GetSize failed: {err}"))?;

    if width == 0 || height == 0 {
        return Err("WIC decoded empty frame".to_owned());
    }

    let stride = width
        .checked_mul(4)
        .ok_or_else(|| "image width overflow".to_owned())?;
    let frame_bytes = (stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "image buffer size overflow".to_owned())?;

    if frame_bytes > max_frame_bytes {
        return Err("image exceeds decoded memory limit".to_owned());
    }

    let mut rgba = vec![0u8; frame_bytes];
    unsafe { converter.CopyPixels(std::ptr::null(), stride, &mut rgba) }
        .map_err(|err| format!("WIC CopyPixels failed: {err}"))?;

    let effective_icc = frame_icc.as_ref().or(decoder_icc).cloned();
    let source = effective_icc.as_ref().cloned().map(SourceColorProfile::Icc);
    compile_rgba_transform(source.as_ref(), target_profile).apply_in_place(&mut rgba);

    Ok(WicDecodedFrame {
        frame: DecodedFrame {
            width,
            height,
            rgba,
            delay: Duration::from_millis(100),
        },
        icc: effective_icc,
    })
}

fn wic_format_label(ext_hint: Option<&str>) -> &'static str {
    match ext_hint {
        Some("jpg" | "jpeg" | "jfif") => "JPEG",
        Some("png") => "PNG",
        Some("heic" | "heif" | "hif") => "HEIC",
        Some("avif") => "AVIF",
        Some("wmf") => "WMF",
        Some("emf") => "EMF",
        Some("jxr" | "wdp") => "JPEG XR",
        Some("dng" | "cr2" | "cr3" | "nef" | "arw" | "orf" | "raf" | "rw2") => "RAW",
        Some("webp") => "WebP",
        _ => "WIC",
    }
}
