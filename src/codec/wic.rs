use std::time::Duration;

use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};

use super::{DecodedFrame, DecodedImage, LoopCount};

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

/// Decodes an image buffer via Windows Imaging Component (HEIC, AVIF, WMF, EMF, RAW, etc.).
pub fn decode_with_wic(
    bytes: &[u8],
    ext_hint: Option<&str>,
    max_bytes: usize,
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

        let mut frames = Vec::with_capacity((frame_count as usize).min(64));
        let mut decoded_bytes = 0usize;
        let mut truncated_frames = false;

        for index in 0..frame_count {
            let frame = decoder
                .GetFrame(index)
                .map_err(|err| format!("WIC failed to read frame {index}: {err}"))?;

            let converter = factory
                .CreateFormatConverter()
                .map_err(|err| format!("WIC failed to create format converter: {err}"))?;

            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppRGBA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|err| format!("WIC RGBA conversion failed: {err}"))?;

            let mut width = 0u32;
            let mut height = 0u32;
            converter
                .GetSize(&mut width, &mut height)
                .map_err(|err| format!("WIC GetSize failed: {err}"))?;

            if width == 0 || height == 0 {
                continue;
            }

            let stride = width
                .checked_mul(4)
                .ok_or_else(|| "image width overflow".to_owned())?;
            let frame_bytes = (stride as usize)
                .checked_mul(height as usize)
                .ok_or_else(|| "image buffer size overflow".to_owned())?;

            if decoded_bytes.saturating_add(frame_bytes) > max_bytes {
                if frames.is_empty() {
                    return Err("image exceeds decoded memory limit".to_owned());
                }
                truncated_frames = true;
                break;
            }

            let mut rgba = vec![0u8; frame_bytes];
            converter
                .CopyPixels(std::ptr::null(), stride, &mut rgba)
                .map_err(|err| format!("WIC CopyPixels failed: {err}"))?;

            decoded_bytes += frame_bytes;
            frames.push(DecodedFrame {
                width,
                height,
                rgba,
                delay: Duration::from_millis(100),
            });
        }

        if frames.is_empty() {
            return Err("WIC decoded zero non-empty frames".to_owned());
        }

        let is_multi_page = frames.len() > 1;
        Ok(DecodedImage {
            frames,
            format_name: wic_format_label(ext_hint),
            loop_count: LoopCount::Infinite,
            is_multi_page,
            truncated_frames,
        })
    }
}

fn wic_format_label(ext_hint: Option<&str>) -> &'static str {
    match ext_hint {
        Some("heic" | "heif" | "hif") => "HEIC",
        Some("avif") => "AVIF",
        Some("jxr" | "wdp") => "JPEG XR",
        Some("wmf") => "WMF",
        Some("emf") => "EMF",
        Some("dng" | "cr2" | "cr3" | "nef" | "arw" | "orf" | "raf" | "rw2") => "RAW",
        _ => "WIC",
    }
}
