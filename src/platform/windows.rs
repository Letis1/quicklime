use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, E_ABORT,
    GlobalFree, HANDLE, HGLOBAL, HWND, INVALID_HANDLE_VALUE, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
    WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadDirectoryChangesW,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IDataObject, IServiceProvider,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_DIB, CF_DIBV5, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop,
    IDropSource, IDropSource_Impl, OleInitialize, OleUninitialize,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, BHID_EnumItems, BHID_SFUIObject, CMF_NORMAL, CMINVOKECOMMANDINFO,
    CMINVOKECOMMANDINFOEX, DragQueryFileW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR,
    FOF_NOERRORUI, FOF_SILENT, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
    FOLDERID_RecycleBinFolder, FileOperation, HDROP, IContextMenu, IEnumShellItems, IFileOperation,
    IFileOperationProgressSink, IFileOperationProgressSink_Impl, IFolderView2, IPersistFolder2,
    IShellBrowser, IShellItem, IShellWindows, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI,
    SEE_MASK_NOASYNC, SEE_MASK_UNICODE, SHCreateItemFromIDList, SHCreateItemFromParsingName,
    SHGetKnownFolderItem, SID_STopLevelBrowser, SIGDN_FILESYSPATH, SORTCOLUMN, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GA_ROOT, GetAncestor, GetForegroundWindow, HMENU,
};
use windows::core::{
    BOOL, GUID, HRESULT, HSTRING, Interface, PCSTR, PCWSTR, PWSTR, Ref, implement, s, w,
};

use super::{
    ClipboardContent, DragOutOutcome, RecycleOutcome, RecycledItem, RestoreError, dib_to_rgba,
};
use crate::source::{FolderSortOrder, SortDirection, SortKey};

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

pub fn publish_encoded_to_clipboard(
    owner_hwnd: Option<isize>,
    png_bytes: &[u8],
    dib_bytes: &[u8],
) -> Result<(), String> {
    let Some(raw_hwnd) = owner_hwnd else {
        return Err("clipboard copy requires an active window handle".to_string());
    };
    let owner = HWND(raw_hwnd as *mut std::ffi::c_void);

    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if png_format == 0 {
        return Err("failed to register PNG clipboard format".to_string());
    }

    // Prepare both native allocations before emptying the clipboard so any OOM preserves prior data.
    let mut png_mem = OwnedHGlobal::allocate(png_bytes)?;
    let mut dib_mem = OwnedHGlobal::allocate(dib_bytes)?;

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

const TSF_DELETE_RECYCLE_IF_POSSIBLE: u32 = 0x0000_0080;

fn is_not_recyclable_hr(hr: HRESULT) -> bool {
    matches!(hr.0 as u32, 0x8027_0035..=0x8027_003A)
}

struct ComStaGuard {
    needs_uninit: bool,
}

impl ComStaGuard {
    fn new() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self { needs_uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Err("Shell file operations require a single-threaded apartment".to_string())
        } else {
            Err(format!("CoInitializeEx failed: 0x{:08X}", hr.0 as u32))
        }
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.needs_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct AdviseGuard<'a> {
    file_op: &'a IFileOperation,
    cookie: Option<u32>,
}

impl Drop for AdviseGuard<'_> {
    fn drop(&mut self) {
        if let Some(cookie) = self.cookie.take() {
            let _ = unsafe { self.file_op.Unadvise(cookie) };
        }
    }
}

fn shell_item_fs_path(item: &IShellItem) -> Option<PathBuf> {
    let pwstr: PWSTR = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
    if pwstr.is_null() {
        return None;
    }
    struct PwstrGuard(PWSTR);
    impl Drop for PwstrGuard {
        fn drop(&mut self) {
            unsafe { CoTaskMemFree(Some(self.0.0.cast())) };
        }
    }
    let _guard = PwstrGuard(pwstr);
    let mut len = 0usize;
    unsafe {
        while *pwstr.0.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(pwstr.0, len);
        Some(PathBuf::from(OsString::from_wide(slice)))
    }
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    const BACKSLASH: u16 = b'\\' as u16;
    const QUESTION: u16 = b'?' as u16;
    const COLON: u16 = b':' as u16;
    if wide.len() >= 4
        && wide[0] == BACKSLASH
        && wide[1] == BACKSLASH
        && wide[2] == QUESTION
        && wide[3] == BACKSLASH
    {
        if wide.len() >= 8
            && (wide[4] == b'U' as u16 || wide[4] == b'u' as u16)
            && (wide[5] == b'N' as u16 || wide[5] == b'n' as u16)
            && (wide[6] == b'C' as u16 || wide[6] == b'c' as u16)
            && wide[7] == BACKSLASH
        {
            let mut unc = Vec::with_capacity(wide.len() - 6);
            unc.push(BACKSLASH);
            unc.push(BACKSLASH);
            unc.extend_from_slice(&wide[8..]);
            return PathBuf::from(OsString::from_wide(&unc));
        }
        // Only strip verbatim prefix from drive-letter paths (e.g. \\?\C:\...); preserve \\?\Volume{...}\...
        if wide.len() >= 7
            && u8::try_from(wide[4]).is_ok_and(|b| b.is_ascii_alphabetic())
            && wide[5] == COLON
            && wide[6] == BACKSLASH
        {
            return PathBuf::from(OsString::from_wide(&wide[4..]));
        }
    }
    path.to_path_buf()
}

fn fold_ascii_u16(unit: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&unit) {
        unit + (b'a' - b'A') as u16
    } else {
        unit
    }
}

fn paths_eq_windows_utf16(a: &Path, b: &Path) -> bool {
    let mut wa = a.as_os_str().encode_wide();
    let mut wb = b.as_os_str().encode_wide();
    loop {
        match (wa.next(), wb.next()) {
            (Some(ua), Some(ub)) => {
                if fold_ascii_u16(ua) != fold_ascii_u16(ub) {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn classify_recycle_completion(
    perf_err: Option<HRESULT>,
    aborted: bool,
    not_recyclable: bool,
    delete_hr: Option<HRESULT>,
    original_path: PathBuf,
    recycled_path: Option<PathBuf>,
) -> Result<RecycleOutcome, String> {
    if not_recyclable
        || perf_err.is_some_and(is_not_recyclable_hr)
        || delete_hr.is_some_and(is_not_recyclable_hr)
    {
        return Ok(RecycleOutcome::NotRecyclable(
            "Recycle Bin is unavailable for this location.".to_string(),
        ));
    }

    if let Some(hr) = perf_err {
        return Err(format!(
            "IFileOperation::PerformOperations failed (0x{:08X})",
            hr.0 as u32
        ));
    }
    if let Some(hr) = delete_hr
        && hr.is_err()
    {
        return Err(format!("Recycle Bin delete failed (0x{:08X})", hr.0 as u32));
    }
    if aborted || delete_hr.is_none() {
        return Err("Recycle Bin delete was aborted before removing the file".to_string());
    }

    match recycled_path {
        Some(recycled_path) => Ok(RecycleOutcome::Recycled(RecycledItem {
            original_path,
            recycled_path,
        })),
        None => Ok(RecycleOutcome::RecycledWithoutRestoreId),
    }
}

#[derive(Default)]
struct RecycleSinkState {
    not_recyclable: bool,
    delete_hr: Option<HRESULT>,
    recycled_path: Option<PathBuf>,
}

#[implement(IFileOperationProgressSink)]
struct RecycleProgressSink {
    state: Arc<Mutex<RecycleSinkState>>,
}

impl IFileOperationProgressSink_Impl for RecycleProgressSink_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn FinishOperations(&self, _hrresult: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrrename: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrmove: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrcopy: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreDeleteItem(
        &self,
        dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        if (dwflags & TSF_DELETE_RECYCLE_IF_POSSIBLE) == 0 {
            if let Ok(mut guard) = self.state.lock() {
                guard.not_recyclable = true;
            }
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        hrdelete: HRESULT,
        psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        if let Ok(mut guard) = self.state.lock() {
            guard.delete_hr = Some(hrdelete);
            if hrdelete.is_ok() {
                guard.recycled_path = psinewlycreated.as_ref().and_then(shell_item_fs_path);
            } else if is_not_recyclable_hr(hrdelete) {
                guard.not_recyclable = true;
            }
        }
        Ok(())
    }

    fn PreNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _psztemplatename: &PCWSTR,
        _dwfileattributes: u32,
        _hrnew: HRESULT,
        _psinewitem: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn UpdateProgress(&self, _iworktotal: u32, _iworksofar: u32) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

pub fn move_to_recycle_bin(path: &Path) -> Result<RecycleOutcome, String> {
    if !path.is_file() {
        return Err(format!("file does not exist: {}", path.display()));
    }

    let abs_path = strip_verbatim_prefix(
        &std::path::absolute(path)
            .map_err(|err| format!("failed to resolve absolute path: {err}"))?,
    );
    let _com = ComStaGuard::new()?;

    let parsing_name = HSTRING::from(abs_path.as_os_str());
    let shell_item: IShellItem = unsafe { SHCreateItemFromParsingName(&parsing_name, None) }
        .map_err(|err| format!("SHCreateItemFromParsingName failed: {err}"))?;

    let file_op: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
        .map_err(|err| format!("CoCreateInstance(FileOperation) failed: {err}"))?;

    let flags = FOF_ALLOWUNDO
        | FOFX_RECYCLEONDELETE
        | FOFX_ADDUNDORECORD
        | FOFX_EARLYFAILURE
        | FOF_SILENT
        | FOF_NOCONFIRMATION
        | FOF_NOERRORUI
        | FOF_NOCONFIRMMKDIR;
    unsafe { file_op.SetOperationFlags(flags) }
        .map_err(|err| format!("IFileOperation::SetOperationFlags failed: {err}"))?;

    let sink_state = Arc::new(Mutex::new(RecycleSinkState::default()));
    let sink: IFileOperationProgressSink = RecycleProgressSink {
        state: Arc::clone(&sink_state),
    }
    .into();
    let cookie = unsafe { file_op.Advise(&sink) }
        .map_err(|err| format!("IFileOperation::Advise failed: {err}"))?;
    let _advise_guard = AdviseGuard {
        file_op: &file_op,
        cookie: Some(cookie),
    };

    unsafe { file_op.DeleteItem(&shell_item, None) }
        .map_err(|err| format!("IFileOperation::DeleteItem failed: {err}"))?;

    let perf_res = unsafe { file_op.PerformOperations() };
    let aborted = unsafe { file_op.GetAnyOperationsAborted() }
        .map(|b| b.as_bool())
        .unwrap_or(false);

    let state = sink_state.lock().expect("recycle sink lock poisoned");
    classify_recycle_completion(
        perf_res.err().map(|e| e.code()),
        aborted,
        state.not_recyclable,
        state.delete_hr,
        abs_path,
        state.recycled_path.clone(),
    )
}

pub fn restore_from_recycle_bin(item: &RecycledItem) -> Result<PathBuf, RestoreError> {
    if std::fs::symlink_metadata(&item.original_path).is_ok() {
        return Err(RestoreError::Collision(
            "a file with that name already exists".to_string(),
        ));
    }
    let Some(parent_dir) = item.original_path.parent().filter(|p| p.is_dir()) else {
        return Err(RestoreError::Other(
            "original parent folder no longer exists".to_string(),
        ));
    };
    let _ = parent_dir;
    if item.original_path.file_name().is_none() {
        return Err(RestoreError::Other(
            "original file name is missing".to_string(),
        ));
    }

    let _com = ComStaGuard::new().map_err(RestoreError::Other)?;

    let rb_folder: IShellItem =
        unsafe { SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None) }
            .map_err(|err| {
                RestoreError::Other(format!("SHGetKnownFolderItem(RecycleBin) failed: {err}"))
            })?;
    let enum_items: IEnumShellItems = unsafe { rb_folder.BindToHandler(None, &BHID_EnumItems) }
        .map_err(|err| {
            RestoreError::Other(format!("BindToHandler(BHID_EnumItems) failed: {err}"))
        })?;

    let mut matched_item: Option<IShellItem> = None;
    loop {
        let mut slot = [None];
        let mut fetched = 0u32;
        let hr = unsafe { enum_items.Next(&mut slot, Some(&mut fetched)) };
        if let Err(err) = hr {
            return Err(RestoreError::Other(format!(
                "IEnumShellItems::Next failed: {err}"
            )));
        }
        if fetched == 0 {
            break;
        }
        if let Some(candidate) = slot[0].take()
            && let Some(fs_path) = shell_item_fs_path(&candidate)
            && paths_eq_windows_utf16(&fs_path, &item.recycled_path)
        {
            matched_item = Some(candidate);
            break;
        }
    }

    let Some(rb_item) = matched_item else {
        return Err(RestoreError::NotFoundInRecycleBin(
            "item is no longer in the Recycle Bin".to_string(),
        ));
    };

    struct MenuGuard(HMENU);
    impl Drop for MenuGuard {
        fn drop(&mut self) {
            let _ = unsafe { DestroyMenu(self.0) };
        }
    }

    let menu: IContextMenu = unsafe { rb_item.BindToHandler(None, &BHID_SFUIObject) }
        .map_err(|err| RestoreError::Other(format!("BindToHandler(IContextMenu) failed: {err}")))?;
    let hmenu = unsafe { CreatePopupMenu() }
        .map_err(|err| RestoreError::Other(format!("CreatePopupMenu failed: {err}")))?;
    let _menu_guard = MenuGuard(hmenu);

    unsafe { menu.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL) }
        .ok()
        .map_err(|err| {
            RestoreError::Other(format!("IContextMenu::QueryContextMenu failed: {err}"))
        })?;

    let verb_a = s!("undelete");
    let verb_w = w!("undelete");
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: SEE_MASK_UNICODE | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: PCSTR(verb_a.as_ptr()),
        lpVerbW: PCWSTR(verb_w.as_ptr()),
        nShow: 0,
        ..Default::default()
    };

    unsafe { menu.InvokeCommand((&raw const info).cast::<CMINVOKECOMMANDINFO>()) }
        .map_err(|err| RestoreError::Other(format!("Recycle Bin undelete failed: {err}")))?;

    if !item.original_path.exists() {
        for _ in 0..50 {
            thread::sleep(Duration::from_millis(10));
            if item.original_path.exists() {
                break;
            }
        }
    }

    if !item.original_path.exists() {
        return Err(RestoreError::Other(
            "restored file did not appear at original location".to_string(),
        ));
    }

    Ok(item.original_path.clone())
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

const FMTID_STORAGE: GUID = GUID::from_u128(0xB725_F130_47EF_101A_A5F1_0260_8C9E_EBAC);
const PID_STG_NAME: u32 = 10;
const PID_STG_SIZE: u32 = 12;
const PID_STG_WRITETIME: u32 = 14;
const PID_STG_STORAGETYPE: u32 = 4;
const FMTID_FILE_EXT: GUID = GUID::from_u128(0xE4F1_0A3C_49E6_405D_8288_A23B_D4EE_AA6C);
const PID_FILE_EXT: u32 = 100;

fn map_explorer_sort_column(fmtid: GUID, pid: u32, direction: i32) -> Option<FolderSortOrder> {
    let dir = if direction > 0 {
        SortDirection::Ascending
    } else if direction < 0 {
        SortDirection::Descending
    } else {
        return None;
    };

    let key = if fmtid == FMTID_STORAGE {
        match pid {
            PID_STG_NAME => SortKey::Name,
            PID_STG_WRITETIME => SortKey::DateModified,
            PID_STG_SIZE => SortKey::Size,
            PID_STG_STORAGETYPE => SortKey::Type,
            _ => return None,
        }
    } else if fmtid == FMTID_FILE_EXT && pid == PID_FILE_EXT {
        SortKey::Type
    } else {
        return None;
    };

    Some(FolderSortOrder {
        key,
        direction: dir,
    })
}

fn trim_trailing_dir_sep(path: &Path) -> PathBuf {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    const BACKSLASH: u16 = b'\\' as u16;
    const COLON: u16 = b':' as u16;
    let mut len = wide.len();
    while len > 0 && wide[len - 1] == BACKSLASH {
        // Keep drive root trailing backslash (e.g. C:\).
        if len == 3 && wide[1] == COLON {
            break;
        }
        len -= 1;
    }
    PathBuf::from(OsString::from_wide(&wide[..len]))
}

pub fn query_explorer_sort_order(dir: &Path) -> Option<FolderSortOrder> {
    let abs_dir = std::path::absolute(dir).ok()?;
    let target_dir = trim_trailing_dir_sep(&strip_verbatim_prefix(&abs_dir));
    let _com = ComStaGuard::new().ok()?;

    let shell_windows: IShellWindows =
        unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) }.ok()?;
    let count = unsafe { shell_windows.Count() }.ok()?;
    if count <= 0 {
        return None;
    }

    let fg = unsafe { GetForegroundWindow() };
    let fg_root = if !fg.0.is_null() {
        unsafe { GetAncestor(fg, GA_ROOT) }
    } else {
        HWND::default()
    };

    let mut fallback: Option<FolderSortOrder> = None;
    for i in 0..count {
        let Ok(disp) = (unsafe { shell_windows.Item(&VARIANT::from(i)) }) else {
            continue;
        };
        let Ok(provider) = disp.cast::<IServiceProvider>() else {
            continue;
        };
        let Ok(browser) =
            (unsafe { provider.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) })
        else {
            continue;
        };
        let Ok(view) = (unsafe { browser.QueryActiveShellView() }) else {
            continue;
        };
        let Ok(folder_view) = view.cast::<IFolderView2>() else {
            continue;
        };
        let Ok(persist) = (unsafe { folder_view.GetFolder::<IPersistFolder2>() }) else {
            continue;
        };
        let Ok(pidl) = (unsafe { persist.GetCurFolder() }) else {
            continue;
        };

        struct PidlGuard(*mut ITEMIDLIST);
        impl Drop for PidlGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CoTaskMemFree(Some(self.0.cast())) };
                }
            }
        }
        let _pidl_guard = PidlGuard(pidl);

        let Ok(item) = (unsafe { SHCreateItemFromIDList::<IShellItem>(pidl) }) else {
            continue;
        };
        let Some(view_path) = shell_item_fs_path(&item) else {
            continue;
        };
        let normalized_view = trim_trailing_dir_sep(&strip_verbatim_prefix(&view_path));
        if !paths_eq_windows_utf16(&normalized_view, &target_dir) {
            continue;
        }

        let col_count = unsafe { folder_view.GetSortColumnCount() }
            .ok()
            .unwrap_or(0);
        if col_count <= 0 {
            continue;
        }
        let mut cols = [SORTCOLUMN::default()];
        if unsafe { folder_view.GetSortColumns(&mut cols) }.is_err() {
            continue;
        }
        let Some(order) = map_explorer_sort_column(
            cols[0].propkey.fmtid,
            cols[0].propkey.pid,
            cols[0].direction.0,
        ) else {
            continue;
        };

        let is_foreground = !fg_root.0.is_null()
            && unsafe { browser.GetWindow() }
                .ok()
                .is_some_and(|bw| unsafe { GetAncestor(bw, GA_ROOT) } == fg_root);
        if is_foreground {
            return Some(order);
        }
        if fallback.is_none() {
            fallback = Some(order);
        }
    }

    fallback
}

#[derive(Clone, Copy)]
struct SendHandle(isize);

impl SendHandle {
    fn from_handle(h: HANDLE) -> Self {
        Self(h.0 as isize)
    }

    fn as_handle(self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }
}

pub struct WindowsFolderWatcher {
    stop_event: HANDLE,
    io_event: HANDLE,
    dir_handle: HANDLE,
    thread: Option<JoinHandle<()>>,
}

impl WindowsFolderWatcher {
    pub fn start(dir: &Path, on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let mut wide_path: Vec<u16> = dir.as_os_str().encode_wide().collect();
        if wide_path.is_empty() {
            return Err("watched directory path is empty".to_string());
        }
        wide_path.push(0);

        let dir_handle = unsafe {
            CreateFileW(
                PCWSTR(wide_path.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map_err(|err| format!("failed to open watched folder {}: {err}", dir.display()))?;

        if dir_handle == INVALID_HANDLE_VALUE || dir_handle.is_invalid() {
            return Err(format!(
                "invalid handle for watched folder {}",
                dir.display()
            ));
        }

        let stop_event = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(ev) => ev,
            Err(err) => {
                let _ = unsafe { CloseHandle(dir_handle) };
                return Err(format!("failed to create watcher stop event: {err}"));
            }
        };

        let io_event = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(ev) => ev,
            Err(err) => {
                let _ = unsafe { CloseHandle(stop_event) };
                let _ = unsafe { CloseHandle(dir_handle) };
                return Err(format!("failed to create watcher io event: {err}"));
            }
        };

        let send_dir = SendHandle::from_handle(dir_handle);
        let send_stop = SendHandle::from_handle(stop_event);
        let send_io = SendHandle::from_handle(io_event);
        let cb: Arc<dyn Fn() + Send + Sync> = Arc::new(on_change);

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);

        let thread = thread::Builder::new()
            .name("quicklime-folder-watch".to_owned())
            .spawn(move || watcher_loop(send_dir, send_stop, send_io, cb, ready_tx));

        let handle = match thread {
            Ok(handle) => handle,
            Err(err) => {
                let _ = unsafe { CloseHandle(io_event) };
                let _ = unsafe { CloseHandle(stop_event) };
                let _ = unsafe { CloseHandle(dir_handle) };
                return Err(format!("failed to spawn folder watcher thread: {err}"));
            }
        };

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop_event,
                io_event,
                dir_handle,
                thread: Some(handle),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                let _ = unsafe { CloseHandle(io_event) };
                let _ = unsafe { CloseHandle(stop_event) };
                let _ = unsafe { CloseHandle(dir_handle) };
                Err(err)
            }
            Err(err) => {
                let _ = unsafe { SetEvent(stop_event) };
                let _ = handle.join();
                let _ = unsafe { CloseHandle(io_event) };
                let _ = unsafe { CloseHandle(stop_event) };
                let _ = unsafe { CloseHandle(dir_handle) };
                Err(format!("folder watcher thread exited unexpectedly: {err}"))
            }
        }
    }
}

impl Drop for WindowsFolderWatcher {
    fn drop(&mut self) {
        let _ = unsafe { SetEvent(self.stop_event) };
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let _ = unsafe { CloseHandle(self.io_event) };
        let _ = unsafe { CloseHandle(self.stop_event) };
        let _ = unsafe { CloseHandle(self.dir_handle) };
    }
}

fn watcher_loop(
    dir_handle: SendHandle,
    stop_event: SendHandle,
    io_event: SendHandle,
    on_change: Arc<dyn Fn() + Send + Sync>,
    ready_tx: std::sync::mpsc::SyncSender<Result<(), String>>,
) {
    let h_dir = dir_handle.as_handle();
    let h_stop = stop_event.as_handle();
    let h_io = io_event.as_handle();
    let notify_filter =
        FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;
    let mut buffer = vec![0u32; 4096];
    let wait_handles = [h_stop, h_io];
    let mut ready_tx = Some(ready_tx);

    loop {
        if let Err(err) = unsafe { ResetEvent(h_io) } {
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Err(format!("ResetEvent failed: {err}")));
            }
            break;
        }
        let mut overlapped = OVERLAPPED {
            hEvent: h_io,
            ..Default::default()
        };

        let issued = unsafe {
            ReadDirectoryChangesW(
                h_dir,
                buffer.as_mut_ptr().cast::<c_void>(),
                (buffer.len() * std::mem::size_of::<u32>()) as u32,
                false,
                notify_filter,
                None,
                Some(&mut overlapped),
                None,
            )
        };
        if let Err(err) = issued {
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Err(format!("ReadDirectoryChangesW failed: {err}")));
            }
            break;
        }
        if let Some(tx) = ready_tx.take() {
            let _ = tx.send(Ok(()));
        }

        let wait_res = unsafe { WaitForMultipleObjects(&wait_handles, false, INFINITE) };
        if wait_res == WAIT_OBJECT_0 {
            let _ = unsafe { CancelIoEx(h_dir, Some(&overlapped)) };
            let mut bytes = 0u32;
            let _ = unsafe { GetOverlappedResult(h_dir, &overlapped, &mut bytes, true) };
            break;
        }
        if wait_res.0 == WAIT_OBJECT_0.0 + 1 {
            let mut bytes = 0u32;
            if unsafe { GetOverlappedResult(h_dir, &overlapped, &mut bytes, false) }.is_ok() {
                on_change();
            } else {
                on_change();
                break;
            }
        } else {
            let _ = unsafe { CancelIoEx(h_dir, Some(&overlapped)) };
            let mut bytes = 0u32;
            let _ = unsafe { GetOverlappedResult(h_dir, &overlapped, &mut bytes, true) };
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::{E_ABORT, E_FAIL, S_OK};
    use windows::core::HRESULT;

    use super::{
        FMTID_FILE_EXT, FMTID_STORAGE, PID_FILE_EXT, PID_STG_NAME, PID_STG_SIZE,
        PID_STG_STORAGETYPE, PID_STG_WRITETIME, WindowsFolderWatcher, classify_recycle_completion,
        is_not_recyclable_hr, map_explorer_sort_column, move_to_recycle_bin,
        paths_eq_windows_utf16, restore_from_recycle_bin, strip_verbatim_prefix,
        trim_trailing_dir_sep,
    };
    use crate::platform::{RecycleOutcome, RecycledItem, RestoreError};
    use crate::source::{FolderSortOrder, SortDirection, SortKey};

    fn utf16_path(units: &[u16]) -> PathBuf {
        PathBuf::from(OsString::from_wide(units))
    }

    #[test]
    fn strip_verbatim_prefix_and_recycle_hr_helpers() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Pics\img.png")),
            PathBuf::from(r"C:\Pics\img.png")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\img.png")),
            PathBuf::from(r"\\server\share\img.png")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Pics\img.png")),
            PathBuf::from(r"C:\Pics\img.png")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(
                r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\photo.png"
            )),
            PathBuf::from(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\photo.png")
        );

        assert!(is_not_recyclable_hr(HRESULT(0x8027_0035u32 as i32)));
        assert!(is_not_recyclable_hr(HRESULT(0x8027_003Au32 as i32)));
        assert!(!is_not_recyclable_hr(HRESULT(0)));
    }

    #[test]
    fn verbatim_strip_and_utf16_compare_preserve_unpaired_surrogates() {
        let suffix: Vec<u16> = "bad_"
            .encode_utf16()
            .chain([0xD800, b'.' as u16, b'p' as u16, b'n' as u16, b'g' as u16])
            .collect();

        let verbatim_local: Vec<u16> = r"\\?\C:\Pics\"
            .encode_utf16()
            .chain(suffix.iter().copied())
            .collect();
        let expected_local: Vec<u16> = r"C:\Pics\"
            .encode_utf16()
            .chain(suffix.iter().copied())
            .collect();
        let stripped_local = strip_verbatim_prefix(&utf16_path(&verbatim_local));
        assert_eq!(
            stripped_local
                .as_os_str()
                .encode_wide()
                .collect::<Vec<u16>>(),
            expected_local
        );

        let verbatim_unc: Vec<u16> = r"\\?\unc\server\share\"
            .encode_utf16()
            .chain(suffix.iter().copied())
            .collect();
        let expected_unc: Vec<u16> = r"\\server\share\"
            .encode_utf16()
            .chain(suffix.iter().copied())
            .collect();
        let stripped_unc = strip_verbatim_prefix(&utf16_path(&verbatim_unc));
        assert_eq!(
            stripped_unc.as_os_str().encode_wide().collect::<Vec<u16>>(),
            expected_unc
        );

        let same_case_folded: Vec<u16> = r"c:\pics\BAD_"
            .encode_utf16()
            .chain([0xD800, b'.' as u16, b'P' as u16, b'N' as u16, b'G' as u16])
            .collect();
        let different_surrogate: Vec<u16> = r"c:\pics\bad_"
            .encode_utf16()
            .chain([0xD801, b'.' as u16, b'p' as u16, b'n' as u16, b'g' as u16])
            .collect();
        assert!(paths_eq_windows_utf16(
            &stripped_local,
            &utf16_path(&same_case_folded)
        ));
        assert!(!paths_eq_windows_utf16(
            &stripped_local,
            &utf16_path(&different_surrogate)
        ));
    }

    #[test]
    fn classify_recycle_completion_handles_outcomes_and_recreated_paths() {
        // Use an existing path (current_exe) to verify Shell S_OK succeeds even if an external
        // tool immediately recreated the original filename after recycling.
        let occupied = std::env::current_exe().expect("current exe path");
        let recycled_dest = PathBuf::from(r"C:\$Recycle.Bin\S-1-5-21\$RTEST.png");

        assert_eq!(
            classify_recycle_completion(
                None,
                false,
                false,
                Some(S_OK),
                occupied.clone(),
                Some(recycled_dest.clone()),
            ),
            Ok(RecycleOutcome::Recycled(RecycledItem {
                original_path: occupied.clone(),
                recycled_path: recycled_dest,
            }))
        );

        assert_eq!(
            classify_recycle_completion(None, false, false, Some(S_OK), occupied.clone(), None),
            Ok(RecycleOutcome::RecycledWithoutRestoreId)
        );

        assert!(matches!(
            classify_recycle_completion(Some(E_ABORT), true, true, None, occupied.clone(), None),
            Ok(RecycleOutcome::NotRecyclable(_))
        ));

        assert!(matches!(
            classify_recycle_completion(
                None,
                false,
                false,
                Some(HRESULT(0x8027_0035u32 as i32)),
                occupied.clone(),
                None
            ),
            Ok(RecycleOutcome::NotRecyclable(_))
        ));

        assert!(
            classify_recycle_completion(None, true, false, Some(S_OK), occupied.clone(), None)
                .is_err()
        );

        assert!(
            classify_recycle_completion(None, false, false, Some(E_FAIL), occupied, None).is_err()
        );
    }

    #[test]
    fn explorer_sort_column_mapping_and_dir_trim_handle_all_modes() {
        assert_eq!(
            map_explorer_sort_column(FMTID_STORAGE, PID_STG_NAME, 1),
            Some(FolderSortOrder {
                key: SortKey::Name,
                direction: SortDirection::Ascending,
            })
        );
        assert_eq!(
            map_explorer_sort_column(FMTID_STORAGE, PID_STG_WRITETIME, -1),
            Some(FolderSortOrder {
                key: SortKey::DateModified,
                direction: SortDirection::Descending,
            })
        );
        assert_eq!(
            map_explorer_sort_column(FMTID_STORAGE, PID_STG_SIZE, 1),
            Some(FolderSortOrder {
                key: SortKey::Size,
                direction: SortDirection::Ascending,
            })
        );
        assert_eq!(
            map_explorer_sort_column(FMTID_STORAGE, PID_STG_STORAGETYPE, -1),
            Some(FolderSortOrder {
                key: SortKey::Type,
                direction: SortDirection::Descending,
            })
        );
        assert_eq!(
            map_explorer_sort_column(FMTID_FILE_EXT, PID_FILE_EXT, 1),
            Some(FolderSortOrder {
                key: SortKey::Type,
                direction: SortDirection::Ascending,
            })
        );
        assert_eq!(map_explorer_sort_column(FMTID_STORAGE, 999, 1), None);
        assert_eq!(
            map_explorer_sort_column(FMTID_STORAGE, PID_STG_NAME, 0),
            None
        );

        assert_eq!(
            trim_trailing_dir_sep(Path::new(r"C:\Pictures\")),
            PathBuf::from(r"C:\Pictures")
        );
        assert_eq!(
            trim_trailing_dir_sep(Path::new(r"C:\")),
            PathBuf::from(r"C:\")
        );
    }

    #[test]
    fn folder_watcher_detects_create_and_modify_and_releases_handle_on_drop() {
        use std::sync::mpsc;
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        let unique = format!(
            "quicklime_watch_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let (tx, rx) = mpsc::channel();
        let watcher = WindowsFolderWatcher::start(&dir, move || {
            let _ = tx.send(());
        })
        .expect("start folder watcher");

        let file_path = dir.join("shot.png");
        std::fs::write(&file_path, b"v1").expect("create file");
        rx.recv_timeout(Duration::from_secs(2))
            .expect("watcher should report file creation");

        while rx.try_recv().is_ok() {}
        std::fs::write(&file_path, b"v2-longer").expect("modify file");
        rx.recv_timeout(Duration::from_secs(2))
            .expect("watcher should report file modification");

        drop(watcher);
        std::fs::remove_dir_all(&dir).expect("watched temp dir should be unlocked after drop");
    }

    #[test]
    #[ignore = "exercises real Windows Recycle Bin; run with --ignored"]
    fn recycle_bin_round_trip_restores_file_and_detects_missing_or_collision() {
        let unique = format!(
            "quicklime_recycle_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file_path = dir.join("sample_recycle.png");
        let payload = b"quicklime-recycle-payload-12345";
        std::fs::write(&file_path, payload).expect("write test file");

        let recycled = match move_to_recycle_bin(&file_path).expect("recycle call succeeds") {
            RecycleOutcome::Recycled(item) => item,
            RecycleOutcome::RecycledWithoutRestoreId => {
                panic!("expected $R path when recycling temp file");
            }
            RecycleOutcome::NotRecyclable(reason) => {
                panic!("temp directory should be recyclable, got: {reason}");
            }
        };
        assert!(!file_path.exists(), "original file should be removed");
        assert!(
            recycled.recycled_path.exists(),
            "$R file should exist in Recycle Bin"
        );

        let restored = restore_from_recycle_bin(&recycled).expect("restore succeeds");
        assert_eq!(restored, recycled.original_path);
        assert_eq!(
            std::fs::read(&file_path).expect("read restored file"),
            payload
        );
        assert!(
            !recycled.recycled_path.exists(),
            "$R file should be removed from Recycle Bin after restore"
        );

        // Removing the restored file clears the path so restoring the stale handle again
        // must report NotFoundInRecycleBin rather than Collision.
        std::fs::remove_file(&file_path).expect("remove restored file before stale restore check");
        assert!(matches!(
            restore_from_recycle_bin(&recycled),
            Err(RestoreError::NotFoundInRecycleBin(_))
        ));

        // Recreate, recycle again, create a colliding file, and verify restore refuses to overwrite it.
        std::fs::write(&file_path, payload).expect("recreate test file");
        let recycled_again = match move_to_recycle_bin(&file_path).expect("second recycle") {
            RecycleOutcome::Recycled(item) => item,
            RecycleOutcome::RecycledWithoutRestoreId => {
                panic!("expected $R path on second recycle")
            }
            RecycleOutcome::NotRecyclable(reason) => panic!("not recyclable: {reason}"),
        };
        std::fs::write(&file_path, b"colliding-file").expect("write colliding file");
        assert!(matches!(
            restore_from_recycle_bin(&recycled_again),
            Err(RestoreError::Collision(_))
        ));
        assert_eq!(
            std::fs::read(&file_path).expect("read colliding file"),
            b"colliding-file"
        );

        std::fs::remove_file(&file_path).expect("remove colliding file");
        restore_from_recycle_bin(&recycled_again).expect("restore after clearing collision");
        assert_eq!(
            std::fs::read(&file_path).expect("read restored file"),
            payload
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
