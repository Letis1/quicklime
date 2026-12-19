use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};

use windows::Win32::Foundation::{ERROR_CANCELLED, GetLastError, HWND};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DEVMODEW, DIB_RGB_COLORS, DM_COPIES,
    DM_IN_BUFFER, DM_IN_PROMPT, DM_ORIENTATION, DM_OUT_BUFFER, DM_PAPERLENGTH, DM_PAPERSIZE,
    DM_PAPERWIDTH, DMORIENT_LANDSCAPE, DMORIENT_PORTRAIT, DMPAPER_USER, DeleteDC, GDI_ERROR,
    GetDeviceCaps, HALFTONE, HDC, HORZRES, IntersectClipRect, LOGPIXELSX, LOGPIXELSY,
    PHYSICALHEIGHT, PHYSICALOFFSETX, PHYSICALOFFSETY, PHYSICALWIDTH, RestoreDC, SRCCOPY, SaveDC,
    SetBrushOrgEx, SetStretchBltMode, StretchDIBits, VERTRES,
};
use windows::Win32::Graphics::Printing::{
    ClosePrinter, DocumentPropertiesW, EnumPrintersW, GetDefaultPrinterW, OpenPrinterW,
    PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_4W,
};
use windows::Win32::Storage::Xps::{
    AbortDoc, DC_COPIES, DOCINFOW, DeviceCapabilitiesW, EndDoc, EndPage, StartDocW, StartPage,
};
use windows::Win32::UI::WindowsAndMessaging::IDOK;
use windows::core::{PCWSTR, PWSTR, w};

use super::{
    PrintJob, PrintJobOutcome, PrinterInfo, PrinterPropertiesResult, rgba_subrect_to_bgr24,
};
use crate::ops::{
    MAX_PRINT_COPIES, PaperSize, PrintOrientation, PrintSettings, PrinterDeviceMetrics,
    compute_print_layout,
};

struct PrinterHandleGuard(PRINTER_HANDLE);

impl Drop for PrinterHandleGuard {
    fn drop(&mut self) {
        if !self.0.Value.is_null() {
            let _ = unsafe { ClosePrinter(self.0) };
        }
    }
}

struct PrinterDcGuard(HDC);

impl Drop for PrinterDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
}

struct DocGuard {
    hdc: HDC,
    active: bool,
}

impl DocGuard {
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for DocGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = unsafe { AbortDoc(self.hdc) };
        }
    }
}

struct SavedDcGuard {
    hdc: HDC,
    saved: i32,
}

impl Drop for SavedDcGuard {
    fn drop(&mut self) {
        if self.saved != 0 {
            let _ = unsafe { RestoreDC(self.hdc, self.saved) };
        }
    }
}

/// 8-byte aligned raw buffer storing a Win32 `DEVMODEW` header plus trailing driver-private bytes.
struct AlignedDevMode {
    words: Vec<u64>,
    byte_len: usize,
}

impl AlignedDevMode {
    fn zeroed(byte_len: usize) -> Self {
        let word_len = byte_len.div_ceil(std::mem::size_of::<u64>()).max(1);
        Self {
            words: vec![0u64; word_len],
            byte_len,
        }
    }

    fn from_bytes(bytes: &[u8]) -> Self {
        let mut buf = Self::zeroed(bytes.len());
        buf.as_bytes_mut().copy_from_slice(bytes);
        buf
    }

    fn as_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), self.byte_len) }
    }

    fn as_bytes_mut(&mut self) -> &mut [u8] {
        unsafe {
            std::slice::from_raw_parts_mut(self.words.as_mut_ptr().cast::<u8>(), self.byte_len)
        }
    }

    fn as_ptr(&self) -> *const DEVMODEW {
        self.words.as_ptr().cast::<DEVMODEW>()
    }

    fn as_mut_ptr(&mut self) -> *mut DEVMODEW {
        self.words.as_mut_ptr().cast::<DEVMODEW>()
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn pwstr_to_string(ptr: PWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.0.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr.0, len);
        let text = OsString::from_wide(slice).to_string_lossy().into_owned();
        if text.is_empty() { None } else { Some(text) }
    }
}

fn query_default_printer_name() -> Option<String> {
    let mut cch = 0u32;
    let _ = unsafe { GetDefaultPrinterW(None, &mut cch) };
    if cch == 0 {
        return None;
    }
    let mut buf = vec![0u16; cch as usize];
    let ok = unsafe { GetDefaultPrinterW(Some(PWSTR(buf.as_mut_ptr())), &mut cch) };
    if !ok.as_bool() {
        return None;
    }
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    let name = OsString::from_wide(&buf[..end])
        .to_string_lossy()
        .into_owned();
    if name.is_empty() { None } else { Some(name) }
}

pub fn enumerate_printers() -> Vec<PrinterInfo> {
    let default_name = query_default_printer_name();
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let mut needed = 0u32;
    let mut returned = 0u32;
    let _ = unsafe { EnumPrintersW(flags, PCWSTR::null(), 4, None, &mut needed, &mut returned) };

    let mut printers: Vec<PrinterInfo> = Vec::new();
    if needed > 0 {
        let word_len = (needed as usize).div_ceil(std::mem::size_of::<u64>());
        let mut backing = vec![0u64; word_len];
        let byte_slice = unsafe {
            std::slice::from_raw_parts_mut(backing.as_mut_ptr().cast::<u8>(), needed as usize)
        };
        if unsafe {
            EnumPrintersW(
                flags,
                PCWSTR::null(),
                4,
                Some(byte_slice),
                &mut needed,
                &mut returned,
            )
        }
        .is_ok()
        {
            let info_size = std::mem::size_of::<PRINTER_INFO_4W>();
            let max_entries = (needed as usize) / info_size;
            let count = (returned as usize).min(max_entries);
            let entries = unsafe {
                std::slice::from_raw_parts(backing.as_ptr().cast::<PRINTER_INFO_4W>(), count)
            };
            for entry in entries {
                let Some(name) = pwstr_to_string(entry.pPrinterName) else {
                    continue;
                };
                if printers.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) {
                    continue;
                }
                let is_default = default_name
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(&name));
                printers.push(PrinterInfo { name, is_default });
            }
        }
    }

    if let Some(def) = default_name
        && !printers.iter().any(|p| p.name.eq_ignore_ascii_case(&def))
    {
        printers.push(PrinterInfo {
            name: def,
            is_default: true,
        });
    }

    printers.sort_by(|a, b| {
        b.is_default.cmp(&a.is_default).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });

    printers
}

fn open_printer(printer_name: &str) -> Result<(PrinterHandleGuard, Vec<u16>), String> {
    if printer_name.trim().is_empty() {
        return Err("No printer selected.".to_owned());
    }
    let wide_name = to_wide_null(printer_name);
    let mut handle = PRINTER_HANDLE::default();
    unsafe { OpenPrinterW(PCWSTR(wide_name.as_ptr()), &mut handle, None) }
        .map_err(|err| format!("Failed to open printer \"{printer_name}\": {err}"))?;
    Ok((PrinterHandleGuard(handle), wide_name))
}

fn build_configured_devmode(
    hprinter: PRINTER_HANDLE,
    wide_name: &[u16],
    settings: &PrintSettings,
    existing_devmode: Option<&[u8]>,
    apply_copies_to_driver: bool,
) -> Result<(AlignedDevMode, u16), String> {
    let needed =
        unsafe { DocumentPropertiesW(None, hprinter, PCWSTR(wide_name.as_ptr()), None, None, 0) };
    let min_size = std::mem::size_of::<DEVMODEW>() as i32;
    if needed < min_size {
        return Err("Printer driver returned an invalid DEVMODE size.".to_owned());
    }
    let dm_size = needed as usize;
    let mut dm_buf = AlignedDevMode::zeroed(dm_size);

    let input_buf = existing_devmode.and_then(|bytes| {
        if bytes.len() >= std::mem::size_of::<DEVMODEW>() {
            let aligned = AlignedDevMode::from_bytes(bytes);
            let header = unsafe { &*aligned.as_ptr() };
            let declared = usize::from(header.dmSize) + usize::from(header.dmDriverExtra);
            if declared == bytes.len() {
                return Some(aligned);
            }
        }
        None
    });

    let init_res = if let Some(prev) = &input_buf {
        unsafe {
            DocumentPropertiesW(
                None,
                hprinter,
                PCWSTR(wide_name.as_ptr()),
                Some(dm_buf.as_mut_ptr()),
                Some(prev.as_ptr()),
                DM_IN_BUFFER.0 | DM_OUT_BUFFER.0,
            )
        }
    } else {
        unsafe {
            DocumentPropertiesW(
                None,
                hprinter,
                PCWSTR(wide_name.as_ptr()),
                Some(dm_buf.as_mut_ptr()),
                None,
                DM_OUT_BUFFER.0,
            )
        }
    };
    if init_res < 0 {
        return Err("Failed to query printer configuration.".to_owned());
    }

    let requested_copies = settings.copies.clamp(1, MAX_PRINT_COPIES);
    let page_loop_copies: u16;

    unsafe {
        let dm = &mut *dm_buf.as_mut_ptr();
        dm.dmFields |= DM_ORIENTATION;
        dm.Anonymous1.Anonymous1.dmOrientation = match settings.orientation {
            PrintOrientation::Portrait => DMORIENT_PORTRAIT as i16,
            PrintOrientation::Landscape => DMORIENT_LANDSCAPE as i16,
        };

        if let Some(paper_id) = settings.paper_size.dmpaper_id() {
            dm.dmFields |= DM_PAPERSIZE;
            dm.dmFields.0 &= !(DM_PAPERWIDTH.0 | DM_PAPERLENGTH.0);
            dm.Anonymous1.Anonymous1.dmPaperSize = paper_id;
        } else {
            let (pw_mm, ph_mm) = settings.paper_size.portrait_mm();
            dm.dmFields |= DM_PAPERSIZE | DM_PAPERWIDTH | DM_PAPERLENGTH;
            dm.Anonymous1.Anonymous1.dmPaperSize = DMPAPER_USER as i16;
            dm.Anonymous1.Anonymous1.dmPaperWidth = (pw_mm * 10.0).round() as i16;
            dm.Anonymous1.Anonymous1.dmPaperLength = (ph_mm * 10.0).round() as i16;
        }

        if apply_copies_to_driver {
            let max_driver_copies = DeviceCapabilitiesW(
                PCWSTR(wide_name.as_ptr()),
                PCWSTR::null(),
                DC_COPIES,
                None,
                Some(dm as *const DEVMODEW),
            );
            if requested_copies > 1 && max_driver_copies >= i32::from(requested_copies) {
                dm.dmFields |= DM_COPIES;
                dm.Anonymous1.Anonymous1.dmCopies = requested_copies as i16;
                page_loop_copies = 1;
            } else {
                dm.dmFields |= DM_COPIES;
                dm.Anonymous1.Anonymous1.dmCopies = 1;
                page_loop_copies = requested_copies;
            }
        } else {
            dm.dmFields |= DM_COPIES;
            dm.Anonymous1.Anonymous1.dmCopies = requested_copies as i16;
            page_loop_copies = 1;
        }
    }

    // Merge modified public fields back through the driver so private DEVMODE fields stay coherent.
    let mut merged = AlignedDevMode::zeroed(dm_size);
    let merge_res = unsafe {
        DocumentPropertiesW(
            None,
            hprinter,
            PCWSTR(wide_name.as_ptr()),
            Some(merged.as_mut_ptr()),
            Some(dm_buf.as_ptr()),
            DM_IN_BUFFER.0 | DM_OUT_BUFFER.0,
        )
    };
    if merge_res >= 0 {
        Ok((merged, page_loop_copies))
    } else {
        Ok((dm_buf, page_loop_copies))
    }
}

pub fn open_printer_properties(
    owner_hwnd: Option<isize>,
    printer_name: &str,
    settings: &PrintSettings,
    existing_devmode: Option<&[u8]>,
) -> Result<Option<PrinterPropertiesResult>, String> {
    let (printer, wide_name) = open_printer(printer_name)?;
    let (configured, _) =
        build_configured_devmode(printer.0, &wide_name, settings, existing_devmode, false)?;

    let mut out_buf = AlignedDevMode::zeroed(configured.byte_len);
    let hwnd = owner_hwnd.map(|raw| HWND(raw as *mut c_void));
    let res = unsafe {
        DocumentPropertiesW(
            hwnd,
            printer.0,
            PCWSTR(wide_name.as_ptr()),
            Some(out_buf.as_mut_ptr()),
            Some(configured.as_ptr()),
            DM_IN_PROMPT.0 | DM_IN_BUFFER.0 | DM_OUT_BUFFER.0,
        )
    };
    if res != IDOK.0 {
        return Ok(None);
    }

    let (orientation, paper_size, copies) = unsafe {
        let dm = &*out_buf.as_ptr();
        let ori = if dm.dmFields.contains(DM_ORIENTATION) {
            match dm.Anonymous1.Anonymous1.dmOrientation as u32 {
                DMORIENT_LANDSCAPE => Some(PrintOrientation::Landscape),
                DMORIENT_PORTRAIT => Some(PrintOrientation::Portrait),
                _ => None,
            }
        } else {
            None
        };
        let paper = if dm.dmFields.contains(DM_PAPERSIZE) {
            PaperSize::from_dmpaper_id(dm.Anonymous1.Anonymous1.dmPaperSize)
        } else {
            None
        };
        let copies = if dm.dmFields.contains(DM_COPIES) && dm.Anonymous1.Anonymous1.dmCopies >= 1 {
            Some((dm.Anonymous1.Anonymous1.dmCopies as u16).clamp(1, MAX_PRINT_COPIES))
        } else {
            None
        };
        (ori, paper, copies)
    };

    Ok(Some(PrinterPropertiesResult {
        devmode: out_buf.as_bytes().to_vec(),
        orientation,
        paper_size,
        copies,
    }))
}

pub fn print_image(job: PrintJob) -> Result<PrintJobOutcome, String> {
    let printer_name = job.settings.printer_name.clone();
    if job.width == 0 || job.height == 0 {
        return Err("Image dimensions must be non-zero.".to_owned());
    }
    let requested_copies = job.settings.copies.clamp(1, MAX_PRINT_COPIES);
    let (printer, wide_name) = open_printer(&printer_name)?;
    let (devmode, page_loop_copies) = build_configured_devmode(
        printer.0,
        &wide_name,
        &job.settings,
        job.devmode.as_deref(),
        true,
    )?;

    let hdc = unsafe {
        CreateDCW(
            w!("WINSPOOL"),
            PCWSTR(wide_name.as_ptr()),
            PCWSTR::null(),
            Some(devmode.as_ptr()),
        )
    };
    if hdc.is_invalid() {
        return Err(format!(
            "Failed to create printer device context for \"{printer_name}\"."
        ));
    }
    let _dc_guard = PrinterDcGuard(hdc);

    let metrics = unsafe {
        PrinterDeviceMetrics {
            dpi_x: f64::from(GetDeviceCaps(Some(hdc), LOGPIXELSX).max(1)),
            dpi_y: f64::from(GetDeviceCaps(Some(hdc), LOGPIXELSY).max(1)),
            physical_width_px: GetDeviceCaps(Some(hdc), PHYSICALWIDTH),
            physical_height_px: GetDeviceCaps(Some(hdc), PHYSICALHEIGHT),
            physical_offset_x_px: GetDeviceCaps(Some(hdc), PHYSICALOFFSETX),
            physical_offset_y_px: GetDeviceCaps(Some(hdc), PHYSICALOFFSETY),
            printable_width_px: GetDeviceCaps(Some(hdc), HORZRES).max(1),
            printable_height_px: GetDeviceCaps(Some(hdc), VERTRES).max(1),
        }
    };

    let page_mm = metrics.physical_page_mm();
    let layout = compute_print_layout(
        (job.width, job.height),
        page_mm,
        job.settings.margins_mm,
        job.settings.scale_mode,
        job.settings.custom_scale_pct,
        job.settings.source_dpi,
        job.settings.alignment,
    );

    let src_rect = layout.source_pixel_rect((job.width, job.height));
    let dest_rect = layout.device_dest_rect(&metrics);
    let clip_rect = layout.device_clip_rect(&metrics);
    let bgr_pixels = rgba_subrect_to_bgr24(job.width, job.height, &job.rgba, src_rect)?;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: i32::try_from(src_rect.width)
                .map_err(|_| "Print image width exceeds GDI range.".to_owned())?,
            biHeight: i32::try_from(src_rect.height)
                .map_err(|_| "Print image height exceeds GDI range.".to_owned())?,
            biPlanes: 1,
            biBitCount: 24,
            biCompression: BI_RGB.0,
            biSizeImage: u32::try_from(bgr_pixels.len())
                .map_err(|_| "Print DIB exceeds 4 GiB limit.".to_owned())?,
            ..Default::default()
        },
        ..Default::default()
    };

    let doc_title = if job.document_name.trim().is_empty() {
        "Quicklime Image"
    } else {
        job.document_name.as_str()
    };
    let wide_doc_title = to_wide_null(doc_title);
    let doc_info = DOCINFOW {
        cbSize: std::mem::size_of::<DOCINFOW>() as i32,
        lpszDocName: PCWSTR(wide_doc_title.as_ptr()),
        ..Default::default()
    };

    let job_id = unsafe { StartDocW(hdc, &doc_info) };
    if job_id <= 0 {
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_CANCELLED {
            return Ok(PrintJobOutcome::Cancelled);
        }
        return Err(format!(
            "Failed to start print job on \"{printer_name}\" (error {}).",
            last_err.0
        ));
    }
    let mut doc_guard = DocGuard { hdc, active: true };

    for _ in 0..page_loop_copies {
        if unsafe { StartPage(hdc) } <= 0 {
            return Err("Failed to start printed page.".to_owned());
        }

        {
            let saved = unsafe { SaveDC(hdc) };
            let _save_guard = SavedDcGuard { hdc, saved };
            let _ = unsafe {
                IntersectClipRect(
                    hdc,
                    clip_rect.x,
                    clip_rect.y,
                    clip_rect.x.saturating_add(clip_rect.width),
                    clip_rect.y.saturating_add(clip_rect.height),
                )
            };
            let _ = unsafe { SetStretchBltMode(hdc, HALFTONE) };
            let _ = unsafe { SetBrushOrgEx(hdc, 0, 0, None) };

            let lines = unsafe {
                StretchDIBits(
                    hdc,
                    dest_rect.x,
                    dest_rect.y,
                    dest_rect.width,
                    dest_rect.height,
                    0,
                    0,
                    src_rect.width as i32,
                    src_rect.height as i32,
                    Some(bgr_pixels.as_ptr().cast()),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                )
            };
            if lines == 0 || lines == GDI_ERROR {
                return Err("Printer driver failed to render image bitmap.".to_owned());
            }
        }

        if unsafe { EndPage(hdc) } <= 0 {
            return Err("Failed to finish printed page.".to_owned());
        }
    }

    if unsafe { EndDoc(hdc) } <= 0 {
        return Err("Failed to finalize print job.".to_owned());
    }
    doc_guard.disarm();

    Ok(PrintJobOutcome::Submitted {
        printer_name,
        copies: requested_copies,
    })
}
