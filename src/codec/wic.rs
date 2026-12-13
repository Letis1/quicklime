use std::sync::Arc;
use std::time::Duration;

use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICBitmapDecoder, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};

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
    // Keep bytes and COM scope alive until after the COM decoder is released.
    _bytes: Arc<[u8]>,
    _com: ComGuard,
}

impl WicStreamDecoder {
    pub(crate) fn new(bytes: &Arc<[u8]>) -> Result<Self, String> {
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
            Ok(Self {
                decoder,
                factory,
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
            decode_single_wic_frame(&self.factory, &self.decoder, index as u32, max_frame_bytes)
        }
    }
}

/// Decodes an image buffer via Windows Imaging Component (HEIC, AVIF, WMF, EMF, RAW, etc.).
pub fn decode_with_wic(
    bytes: &[u8],
    ext_hint: Option<&str>,
    budgets: DecodeBudgets,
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

        let frame_count = decoder
            .GetFrameCount()
            .map_err(|err| format!("WIC frame count query failed: {err}"))?
            .max(1);

        let first = Arc::new(decode_single_wic_frame(
            &factory,
            &decoder,
            0,
            budgets.max_single_frame,
        )?);
        let first_bytes = first.rgba.len();
        let format_name = wic_format_label(ext_hint);

        if frame_count > 1
            && first_bytes.saturating_mul(frame_count as usize) > budgets.max_anim_eager
        {
            return Ok(DecodedImage {
                frames: vec![first],
                overview: None,
                format_name,
                loop_count: LoopCount::Infinite,
                is_multi_page: true,
                truncated_frames: false,
                metadata: ImageMetadata::default(),
                stream: Some(StreamingAnimationSpec {
                    bytes: Arc::from(bytes),
                    format: StreamFormat::Wic,
                    total_frames: frame_count as usize,
                    is_multi_page: true,
                    max_frame_bytes: budgets.max_single_frame,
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
            ) {
                Ok(frame) => frame,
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
                    format_name,
                    loop_count: LoopCount::Infinite,
                    is_multi_page: true,
                    truncated_frames: false,
                    metadata: ImageMetadata::default(),
                    stream: Some(StreamingAnimationSpec {
                        bytes: Arc::from(bytes),
                        format: StreamFormat::Wic,
                        total_frames: frame_count as usize,
                        is_multi_page: true,
                        max_frame_bytes: budgets.max_single_frame,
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
            format_name,
            loop_count: LoopCount::Infinite,
            is_multi_page,
            truncated_frames,
            metadata: ImageMetadata::default(),
            stream: None,
        })
    }
}

unsafe fn decode_single_wic_frame(
    factory: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
    index: u32,
    max_frame_bytes: usize,
) -> Result<DecodedFrame, String> {
    let frame = unsafe { decoder.GetFrame(index) }
        .map_err(|err| format!("WIC failed to read frame {index}: {err}"))?;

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

    Ok(DecodedFrame {
        width,
        height,
        rgba,
        delay: Duration::from_millis(100),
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
