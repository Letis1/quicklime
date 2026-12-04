use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, GlobalFree, HANDLE, HGLOBAL,
    HWND, RPC_E_CHANGED_MODE, S_OK,
};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_DIB, CF_DIBV5, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop,
    IDropSource, IDropSource_Impl, OleInitialize, OleUninitialize,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{
    BHID_DataObject, DragQueryFileW, HDROP, IShellItem, SHCreateItemFromParsingName,
};
use windows::core::{BOOL, HRESULT, HSTRING, implement, w};

use super::{ClipboardContent, DragOutOutcome, dib_to_rgba, encode_rgba_to_png, rgba_to_dib24};

struct OleScope {
    needs_uninit: bool,
}

impl OleScope {
    fn new() -> Result<Self, String> {
        let res = unsafe { OleInitialize(None) };
        match res {
            Ok(()) => Ok(Self { needs_uninit: true }),
            Err(err) if err.code() == RPC_E_CHANGED_MODE => {
                Err("OLE drag-drop requires a single-threaded apartment".to_string())
            }
            Err(err) => Err(format!("OleInitialize failed: {err}")),
        }
    }
}

impl Drop for OleScope {
    fn drop(&mut self) {
        if self.needs_uninit {
            unsafe { OleUninitialize() };
        }
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open(owner: Option<HWND>) -> Result<Self, String> {
        // Retry briefly in case a clipboard manager or OS tool momentarily holds the clipboard lock.
        for attempt in 0..6 {
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Self);
            }
            if attempt < 5 {
                thread::sleep(Duration::from_millis(10));
            }
        }
        Err("failed to open Windows clipboard".to_string())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

struct OwnedHGlobal(Option<HGLOBAL>);

impl OwnedHGlobal {
    fn allocate(bytes: &[u8]) -> Result<Self, String> {
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }
            .map_err(|err| format!("GlobalAlloc failed: {err}"))?;
        let guard = Self(Some(hglobal));

        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            return Err("GlobalLock failed while writing clipboard".to_string());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), locked as *mut u8, bytes.len());
            let _ = GlobalUnlock(hglobal);
        }

        Ok(guard)
    }

    fn handle(&self) -> Option<HANDLE> {
        self.0.map(|h| HANDLE(h.0))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for OwnedHGlobal {
    fn drop(&mut self) {
        if let Some(hglobal) = self.0.take() {
            let _ = unsafe { GlobalFree(Some(hglobal)) };
        }
    }
}

#[implement(IDropSource)]
struct QuicklimeDropSource;

impl IDropSource_Impl for QuicklimeDropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() || (grfkeystate & MK_RBUTTON) != MODIFIERKEYS_FLAGS(0) {
            return DRAGDROP_S_CANCEL;
        }
        if (grfkeystate & MK_LBUTTON) == MODIFIERKEYS_FLAGS(0) {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

pub fn copy_rgba_to_clipboard(
    owner_hwnd: Option<isize>,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let Some(raw_hwnd) = owner_hwnd else {
        return Err("clipboard copy requires an active window handle".to_string());
    };
    let owner = HWND(raw_hwnd as *mut std::ffi::c_void);

    let png_bytes = encode_rgba_to_png(width, height, rgba)?;
    let dib_bytes = rgba_to_dib24(width, height, rgba)?;

    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if png_format == 0 {
        return Err("failed to register PNG clipboard format".to_string());
    }

    // Prepare both native allocations before emptying the clipboard so any OOM preserves prior data.
    let mut png_mem = OwnedHGlobal::allocate(&png_bytes)?;
    let mut dib_mem = OwnedHGlobal::allocate(&dib_bytes)?;

    // OpenClipboard must bind to an owned HWND so EmptyClipboard assigns ownership and SetClipboardData succeeds.
    let _clipboard = ClipboardGuard::open(Some(owner))?;
    unsafe { EmptyClipboard() }.map_err(|err| format!("EmptyClipboard failed: {err}"))?;

    unsafe { SetClipboardData(png_format, png_mem.handle()) }
        .map_err(|err| format!("SetClipboardData(format={png_format}) failed: {err}"))?;
    png_mem.disarm();

    unsafe { SetClipboardData(CF_DIB.0 as u32, dib_mem.handle()) }
        .map_err(|err| format!("SetClipboardData(format={}) failed: {err}", CF_DIB.0))?;
    dib_mem.disarm();

    Ok(())
}

pub fn read_from_clipboard() -> Result<Option<ClipboardContent>, String> {
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let _clipboard = ClipboardGuard::open(None)?;

    if png_format != 0 && unsafe { IsClipboardFormatAvailable(png_format) }.is_ok() {
        let bytes = read_clipboard_bytes(png_format)?;
        if !bytes.is_empty() {
            return Ok(Some(ClipboardContent::Png(bytes)));
        }
    }

    if unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_ok() {
        let files = read_clipboard_hdrop()?;
        if !files.is_empty() {
            return Ok(Some(ClipboardContent::Files(files)));
        }
    }

    let mut dibv5_err: Option<String> = None;
    if unsafe { IsClipboardFormatAvailable(CF_DIBV5.0 as u32) }.is_ok() {
        match read_clipboard_bytes(CF_DIBV5.0 as u32).and_then(|dib| dib_to_rgba(&dib)) {
            Ok((width, height, rgba)) => {
                return Ok(Some(ClipboardContent::Rgba {
                    width,
                    height,
                    rgba,
                }));
            }
            Err(err) => dibv5_err = Some(err),
        }
    }

    if unsafe { IsClipboardFormatAvailable(CF_DIB.0 as u32) }.is_ok() {
        let dib = read_clipboard_bytes(CF_DIB.0 as u32)?;
        let (width, height, rgba) = dib_to_rgba(&dib)?;
        return Ok(Some(ClipboardContent::Rgba {
            width,
            height,
            rgba,
        }));
    }

    if let Some(err) = dibv5_err {
        return Err(err);
    }

    Ok(None)
}

pub fn start_file_drag_out(path: &Path) -> Result<DragOutOutcome, String> {
    if !path.is_file() {
        return Err(format!("drag-out file does not exist: {}", path.display()));
    }

    let abs_path = std::path::absolute(path)
        .map_err(|err| format!("failed to resolve absolute drag-out path: {err}"))?;
    let _ole = OleScope::new()?;

    let parsing_name = HSTRING::from(abs_path.as_os_str());
    let shell_item: IShellItem = unsafe { SHCreateItemFromParsingName(&parsing_name, None) }
        .map_err(|err| format!("SHCreateItemFromParsingName failed: {err}"))?;
    let data_object: IDataObject = unsafe { shell_item.BindToHandler(None, &BHID_DataObject) }
        .map_err(|err| format!("IShellItem::BindToHandler(BHID_DataObject) failed: {err}"))?;

    let drop_source: IDropSource = QuicklimeDropSource.into();
    let mut effect = DROPEFFECT_NONE;
    let hr = unsafe { DoDragDrop(&data_object, &drop_source, DROPEFFECT_COPY, &mut effect) };

    if hr == DRAGDROP_S_DROP {
        if (effect.0 & DROPEFFECT_COPY.0) != 0 {
            Ok(DragOutOutcome::Copied)
        } else {
            Ok(DragOutOutcome::Cancelled)
        }
    } else if hr == DRAGDROP_S_CANCEL {
        Ok(DragOutOutcome::Cancelled)
    } else {
        Err(format!(
            "DoDragDrop failed with HRESULT 0x{:08X}",
            hr.0 as u32
        ))
    }
}

fn read_clipboard_bytes(format: u32) -> Result<Vec<u8>, String> {
    let handle = unsafe { GetClipboardData(format) }
        .map_err(|err| format!("GetClipboardData(format={format}) failed: {err}"))?;
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return Ok(Vec::new());
    }
    if size > crate::codec::MAX_DECODED_IMAGE_BYTES {
        return Err("clipboard payload exceeds 256 MiB limit".to_string());
    }

    let locked = unsafe { GlobalLock(hglobal) };
    if locked.is_null() {
        return Err(format!("GlobalLock failed for clipboard format {format}"));
    }

    let slice = unsafe { std::slice::from_raw_parts(locked as *const u8, size) };
    let out = slice.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Ok(out)
}

fn read_clipboard_hdrop() -> Result<Vec<PathBuf>, String> {
    let handle = unsafe { GetClipboardData(CF_HDROP.0 as u32) }
        .map_err(|err| format!("GetClipboardData(CF_HDROP) failed: {err}"))?;
    let hdrop = HDROP(handle.0);

    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut paths = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, idx, None) };
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let written = unsafe { DragQueryFileW(hdrop, idx, Some(&mut buf)) };
        if written > 0 {
            paths.push(PathBuf::from(OsString::from_wide(&buf[..written as usize])));
        }
    }
    Ok(paths)
}
