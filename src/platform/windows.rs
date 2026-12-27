use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    CloseHandle, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, E_ABORT,
    ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, FILETIME, GlobalFree, HANDLE, HGLOBAL, HWND,
    INVALID_HANDLE_VALUE, LPARAM, LRESULT, RPC_E_CHANGED_MODE, S_FALSE, S_OK, SYSTEMTIME,
    WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, MOVE_FILE_FLAGS,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_EXISTING,
    ReadDirectoryChangesW,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IDataObject, IServiceProvider,
};
use windows::Win32::System::DataExchange::{
    COPYDATASTRUCT, CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_DIB, CF_DIBV5, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop,
    IDropSource, IDropSource_Impl, OleInitialize, OleUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, ReleaseMutex, ResetEvent, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, BHID_EnumItems, BHID_SFUIObject, CMF_NORMAL, CMINVOKECOMMANDINFO,
    CMINVOKECOMMANDINFOEX, DragQueryFileW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR,
    FOF_NOERRORUI, FOF_SILENT, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
    FOLDERID_RecycleBinFolder, FileOperation, HDROP, IContextMenu, IEnumShellItems, IFileOperation,
    IFileOperationProgressSink, IFileOperationProgressSink_Impl, IFolderView2, ILCreateFromPathW,
    ILFree, IPersistFolder2, IShellBrowser, IShellItem, IShellWindows, KF_FLAG_DEFAULT,
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_UNICODE, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
    SHChangeNotify, SHCreateItemFromIDList, SHCreateItemFromParsingName, SHGetKnownFolderItem,
    SHOpenFolderAndSelectItems, SID_STopLevelBrowser, SIGDN_FILESYSPATH, SORTCOLUMN, ShellExecuteW,
    ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowExW, GA_ROOT, GetAncestor, GetForegroundWindow,
    GetMessageW, GetWindowThreadProcessId, HMENU, HWND_MESSAGE, IsIconic, MB_ICONERROR, MB_OK, MSG,
    MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SW_RESTORE, SW_SHOWNORMAL,
    SendMessageTimeoutW, SetForegroundWindow, ShowWindow, SystemParametersInfoW, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_CLOSE, WM_COPYDATA, WM_NCDESTROY, WNDCLASSW,
};
use windows::core::{
    BOOL, GUID, HRESULT, HSTRING, Interface, PCSTR, PCWSTR, PWSTR, Ref, implement, s, w,
};

use super::{
    ClipboardContent, DragOutOutcome, MonitorIccProfile, RecycleOutcome, RecycledItem,
    RestoreError, WallpaperStyle, WindowsIntegrationStatus, dib_to_rgba,
};
use crate::source::{
    FolderSortOrder, SUPPORTED_ARCHIVE_EXTENSIONS, SUPPORTED_IMAGE_EXTENSIONS,
    SUPPORTED_VIDEO_EXTENSIONS, SortDirection, SortKey,
};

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

pub fn show_fatal_error_dialog(title: &str, message: &str) {
    let title_w = HSTRING::from(title);
    let msg_w = HSTRING::from(message);
    let _ = unsafe { MessageBoxW(None, &msg_w, &title_w, MB_OK | MB_ICONERROR) };
}

pub fn rename_file_no_replace(old_path: &Path, new_path: &Path) -> Result<(), String> {
    let old_abs = strip_verbatim_prefix(
        &std::path::absolute(old_path)
            .map_err(|err| format!("failed to resolve source path: {err}"))?,
    );
    let new_abs = strip_verbatim_prefix(
        &std::path::absolute(new_path)
            .map_err(|err| format!("failed to resolve target path: {err}"))?,
    );
    let old_w: Vec<u16> = old_abs.as_os_str().encode_wide().chain(Some(0)).collect();
    let new_w: Vec<u16> = new_abs.as_os_str().encode_wide().chain(Some(0)).collect();

    unsafe {
        MoveFileExW(
            PCWSTR(old_w.as_ptr()),
            PCWSTR(new_w.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(|err| {
        let code = err.code().0 as u32 & 0xFFFF;
        if code == 183 || code == 80 {
            let target_name = new_abs
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("target");
            format!("A file named \"{target_name}\" already exists.")
        } else if code == 5 || code == 32 || code == 33 {
            format!("Access denied or file is locked: {}", old_abs.display())
        } else {
            format!("Rename failed: {err}")
        }
    })
}

pub fn replace_file_atomic(tmp_path: &Path, target_path: &Path) -> Result<(), String> {
    let tmp_abs = strip_verbatim_prefix(
        &std::path::absolute(tmp_path)
            .map_err(|err| format!("failed to resolve temp save path: {err}"))?,
    );
    let target_abs = strip_verbatim_prefix(
        &std::path::absolute(target_path)
            .map_err(|err| format!("failed to resolve target save path: {err}"))?,
    );
    let tmp_w: Vec<u16> = tmp_abs.as_os_str().encode_wide().chain(Some(0)).collect();
    let target_w: Vec<u16> = target_abs
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();

    unsafe {
        MoveFileExW(
            PCWSTR(tmp_w.as_ptr()),
            PCWSTR(target_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|err| {
        let code = err.code().0 as u32 & 0xFFFF;
        if code == 5 || code == 32 || code == 33 {
            format!("Access denied or file is locked: {}", target_abs.display())
        } else {
            format!("Failed to replace {}: {err}", target_abs.display())
        }
    })
}

pub fn reveal_in_explorer(path: &Path) -> Result<(), String> {
    let abs_path = strip_verbatim_prefix(
        &std::path::absolute(path).map_err(|err| format!("failed to resolve path: {err}"))?,
    );
    let wide: Vec<u16> = abs_path.as_os_str().encode_wide().chain(Some(0)).collect();
    let _com = ComStaGuard::new()?;

    struct PidlGuard(*mut ITEMIDLIST);
    impl Drop for PidlGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ILFree(Some(self.0)) };
            }
        }
    }

    let pidl = PidlGuard(unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) });
    if pidl.0.is_null() {
        return Err(format!("could not locate {}", abs_path.display()));
    }
    unsafe { SHOpenFolderAndSelectItems(pidl.0, None, 0) }
        .map_err(|err| format!("failed to open Explorer for {}: {err}", abs_path.display()))
}

/// Hides or reveals a shown top-level window via DWM cloaking, keeping it laid out and
/// presentable while invisible. Returns `false` if DWM rejected the request.
pub fn set_window_cloaked(raw_hwnd: isize, cloaked: bool) -> bool {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};

    let hwnd = HWND(raw_hwnd as *mut std::ffi::c_void);
    let value = BOOL::from(cloaked);
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            std::ptr::from_ref(&value).cast(),
            std::mem::size_of::<BOOL>() as u32,
        )
    }
    .is_ok()
}

/// Applies dark titlebar styling matching Quicklime's chrome before the window becomes visible.
pub fn apply_dark_window_chrome(raw_hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };

    let hwnd = HWND(raw_hwnd as *mut std::ffi::c_void);
    let dark = BOOL::from(true);
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::from_ref(&dark).cast(),
            std::mem::size_of::<BOOL>() as u32,
        )
    };
    // Match `CHROME_BG` (#1A1C21) as Win32 COLORREF (0x00BBGGRR).
    let caption_color: u32 = 0x0021_1C1A;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            std::ptr::from_ref(&caption_color).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
}

const STARTUP_PAINT_SUBCLASS_ID: usize = 0x514C_5350;
const STARTUP_PREVIEW_MAX_DIM: u32 = 2048;

struct StartupPreviewBitmap {
    orig_width: u32,
    orig_height: u32,
    bmp_width: u32,
    bmp_height: u32,
    bgra: Vec<u8>,
}

struct StartupPaintData {
    layout: super::StartupChromeLayout,
    preview: Option<StartupPreviewBitmap>,
}

struct StartupPaintState {
    removed: std::sync::atomic::AtomicBool,
    data: Mutex<StartupPaintData>,
}

pub struct StartupPaintOverlay {
    hwnd: HWND,
    state: Arc<StartupPaintState>,
}

impl StartupPaintOverlay {
    pub fn set_layout(&self, layout: super::StartupChromeLayout) {
        if self
            .state
            .removed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        if let Ok(mut guard) = self.state.data.lock() {
            guard.layout = layout;
        }
        self.invalidate();
    }

    pub fn set_preview_frame(&self, width: u32, height: u32, rgba: &[u8], repaint_now: bool) {
        if self
            .state
            .removed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        let Some(bmp) = build_startup_preview_bitmap(width, height, rgba) else {
            return;
        };
        if let Ok(mut guard) = self.state.data.lock() {
            guard.preview = Some(bmp);
        }
        if repaint_now {
            self.force_paint_now();
        }
    }

    pub fn clear_preview_frame(&self) {
        if self
            .state
            .removed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        if let Ok(mut guard) = self.state.data.lock() {
            guard.preview = None;
        }
        self.invalidate();
    }

    pub fn invalidate(&self) {
        use windows::Win32::Graphics::Gdi::InvalidateRect;
        if !self
            .state
            .removed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
    }

    pub fn force_paint_now(&self) {
        use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow};
        if !self
            .state
            .removed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
            let _ = unsafe { UpdateWindow(self.hwnd) };
        }
    }
}

impl Drop for StartupPaintOverlay {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        use windows::Win32::UI::Shell::RemoveWindowSubclass;

        if !self.state.removed.swap(true, Ordering::AcqRel) {
            let raw_ptr = Arc::as_ptr(&self.state);
            let _ = unsafe {
                RemoveWindowSubclass(
                    self.hwnd,
                    Some(startup_paint_subclass_proc),
                    STARTUP_PAINT_SUBCLASS_ID,
                )
            };
            unsafe { drop(Arc::from_raw(raw_ptr)) };
        }
    }
}

pub fn install_startup_paint_overlay(
    raw_hwnd: isize,
    layout: super::StartupChromeLayout,
) -> Option<StartupPaintOverlay> {
    use std::sync::atomic::AtomicBool;
    use windows::Win32::UI::Shell::SetWindowSubclass;

    let hwnd = HWND(raw_hwnd as *mut std::ffi::c_void);
    let state = Arc::new(StartupPaintState {
        removed: AtomicBool::new(false),
        data: Mutex::new(StartupPaintData {
            layout,
            preview: None,
        }),
    });
    let raw_ptr = Arc::into_raw(Arc::clone(&state)) as usize;
    let ok = unsafe {
        SetWindowSubclass(
            hwnd,
            Some(startup_paint_subclass_proc),
            STARTUP_PAINT_SUBCLASS_ID,
            raw_ptr,
        )
    }
    .as_bool();
    if ok {
        Some(StartupPaintOverlay { hwnd, state })
    } else {
        unsafe { drop(Arc::from_raw(raw_ptr as *const StartupPaintState)) };
        None
    }
}

fn build_startup_preview_bitmap(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Option<StartupPreviewBitmap> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return None;
    }

    let (bmp_w, bmp_h) =
        crate::render::viewport::fit_texture_dimensions(width, height, STARTUP_PREVIEW_MAX_DIM);
    let owned_scaled;
    let src_rgba: &[u8] = if (bmp_w, bmp_h) == (width, height) {
        rgba
    } else {
        owned_scaled = crate::render::viewport::downscale_rgba_premultiplied(
            width, height, rgba, bmp_w, bmp_h,
        );
        &owned_scaled
    };

    let w = bmp_w as usize;
    let h = bmp_h as usize;
    let mut bgra = vec![0u8; w * h * 4];
    for y in 0..h {
        let row_off = y * w * 4;
        let src_row = &src_rgba[row_off..row_off + w * 4];
        let dst_row = &mut bgra[row_off..row_off + w * 4];
        let tile_y = y / 10;
        for (x, (src_px, dst_px)) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            .enumerate()
        {
            let a = src_px[3];
            if a == 255 {
                *dst_px = [src_px[2], src_px[1], src_px[0], 255];
            } else {
                let even = ((x / 10) + tile_y) & 1 == 0;
                let (bg_r, bg_g, bg_b) = if even {
                    (30u16, 32, 37)
                } else {
                    (38u16, 40, 46)
                };
                let a16 = u16::from(a);
                let inv = 255 - a16;
                let r = ((u16::from(src_px[0]) * a16 + bg_r * inv + 127) / 255) as u8;
                let g = ((u16::from(src_px[1]) * a16 + bg_g * inv + 127) / 255) as u8;
                let b = ((u16::from(src_px[2]) * a16 + bg_b * inv + 127) / 255) as u8;
                *dst_px = [b, g, r, 255];
            }
        }
    }

    Some(StartupPreviewBitmap {
        orig_width: width,
        orig_height: height,
        bmp_width: bmp_w,
        bmp_height: bmp_h,
        bgra,
    })
}

fn paint_startup_surface(hwnd: HWND, state: &StartupPaintState) {
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, COLORONCOLOR,
        CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, EndPaint, FillRect, HALFTONE, HBRUSH, IntersectClipRect, PAINTSTRUCT,
        SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchDIBits,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_invalid() {
        return;
    }

    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        let _ = unsafe { EndPaint(hwnd, &ps) };
        return;
    }
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        let _ = unsafe { EndPaint(hwnd, &ps) };
        return;
    }

    let mem_dc = unsafe { CreateCompatibleDC(Some(hdc)) };
    let mem_bmp = if !mem_dc.is_invalid() {
        unsafe { CreateCompatibleBitmap(hdc, width, height) }
    } else {
        Default::default()
    };
    let use_double_buffer = !mem_dc.is_invalid() && !mem_bmp.is_invalid();
    let old_bmp = if use_double_buffer {
        unsafe { SelectObject(mem_dc, mem_bmp.into()) }
    } else {
        Default::default()
    };
    let draw_dc = if use_double_buffer { mem_dc } else { hdc };

    let fill_solid = |dc, rect: RECT, colorref: u32| {
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let brush: HBRUSH = unsafe { CreateSolidBrush(COLORREF(colorref)) };
        if !brush.is_invalid() {
            let _ = unsafe { FillRect(dc, &rect, brush) };
            let _ = unsafe { DeleteObject(brush.into()) };
        }
    };

    // Match Quicklime's darkroom palette (`VIEWPORT_BG` #16171A, `CHROME_BG` #1A1C21, `BORDER_SUBTLE` #2A2E38).
    const VIEWPORT_BG: u32 = 0x001A_1716;
    const CHROME_BG: u32 = 0x0021_1C1A;
    const BORDER_SUBTLE: u32 = 0x0038_2E2A;

    fill_solid(draw_dc, client, VIEWPORT_BG);

    if let Ok(guard) = state.data.lock() {
        let layout = guard.layout;
        let scale = layout.scale_factor.clamp(0.5, 4.0);
        let border_px = (1.0 * scale).round().max(1.0) as i32;

        let (top_h, bot_top, mut vp_left, mut vp_right) = if layout.fullscreen {
            (0i32, height, 0i32, width)
        } else {
            let top_h = (40.0 * scale).round().min(height as f32) as i32;
            let bot_h = (32.0 * scale).round().min((height - top_h).max(0) as f32) as i32;
            let bot_top = (height - bot_h).max(top_h);

            // Top toolbar & bottom status bar placeholders.
            fill_solid(
                draw_dc,
                RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: top_h,
                },
                CHROME_BG,
            );
            fill_solid(
                draw_dc,
                RECT {
                    left: 0,
                    top: (top_h - border_px).max(0),
                    right: width,
                    bottom: top_h,
                },
                BORDER_SUBTLE,
            );

            fill_solid(
                draw_dc,
                RECT {
                    left: 0,
                    top: bot_top,
                    right: width,
                    bottom: height,
                },
                CHROME_BG,
            );
            fill_solid(
                draw_dc,
                RECT {
                    left: 0,
                    top: bot_top,
                    right: width,
                    bottom: (bot_top + border_px).min(height),
                },
                BORDER_SUBTLE,
            );

            (top_h, bot_top, 0i32, width)
        };
        if !layout.fullscreen && layout.files_sidebar_open {
            let left_w = (layout.files_sidebar_width * scale)
                .round()
                .min((width / 2) as f32) as i32;
            fill_solid(
                draw_dc,
                RECT {
                    left: 0,
                    top: top_h,
                    right: left_w,
                    bottom: bot_top,
                },
                CHROME_BG,
            );
            fill_solid(
                draw_dc,
                RECT {
                    left: (left_w - border_px).max(0),
                    top: top_h,
                    right: left_w,
                    bottom: bot_top,
                },
                BORDER_SUBTLE,
            );
            vp_left = left_w;
        }
        if !layout.fullscreen && layout.info_panel_open {
            let right_w = (layout.info_panel_width * scale)
                .round()
                .min(((width - vp_left) / 2).max(0) as f32) as i32;
            let right_x = (width - right_w).max(vp_left);
            fill_solid(
                draw_dc,
                RECT {
                    left: right_x,
                    top: top_h,
                    right: width,
                    bottom: bot_top,
                },
                CHROME_BG,
            );
            fill_solid(
                draw_dc,
                RECT {
                    left: right_x,
                    top: top_h,
                    right: (right_x + border_px).min(width),
                    bottom: bot_top,
                },
                BORDER_SUBTLE,
            );
            vp_right = right_x;
        }

        let vp_w = (vp_right - vp_left).max(0) as u32;
        let vp_h = (bot_top - top_h).max(0) as u32;
        if let Some(bmp) = &guard.preview
            && vp_w > 0
            && vp_h > 0
        {
            let zoom = crate::render::compute_effective_zoom_padded(
                layout.zoom_mode,
                [bmp.orig_width, bmp.orig_height],
                [vp_w, vp_h],
                0.0,
            );
            let scaled_w = (bmp.orig_width as f32 * zoom).max(1.0);
            let scaled_h = (bmp.orig_height as f32 * zoom).max(1.0);
            let raw_left = vp_left as f32 + (vp_w as f32 - scaled_w) * 0.5;
            let raw_top = top_h as f32 + (vp_h as f32 - scaled_h) * 0.5;
            let dst_x = (raw_left + 0.5).floor() as i32;
            let dst_y = (raw_top + 0.5).floor() as i32;
            let dst_w = scaled_w.round().max(1.0) as i32;
            let dst_h = scaled_h.round().max(1.0) as i32;

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: bmp.bmp_width as i32,
                    biHeight: -(bmp.bmp_height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            unsafe {
                let _ = IntersectClipRect(draw_dc, vp_left, top_h, vp_right, bot_top);
                let mode = if layout.smooth_scaling {
                    HALFTONE
                } else {
                    COLORONCOLOR
                };
                let _ = SetStretchBltMode(draw_dc, mode);
                let _ = SetBrushOrgEx(draw_dc, 0, 0, None);
                let _ = StretchDIBits(
                    draw_dc,
                    dst_x,
                    dst_y,
                    dst_w,
                    dst_h,
                    0,
                    0,
                    bmp.bmp_width as i32,
                    bmp.bmp_height as i32,
                    Some(bmp.bgra.as_ptr().cast()),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        }
    }

    if use_double_buffer {
        let _ = unsafe { BitBlt(hdc, 0, 0, width, height, Some(mem_dc), 0, 0, SRCCOPY) };
        let _ = unsafe { SelectObject(mem_dc, old_bmp) };
    }
    if !mem_bmp.is_invalid() {
        let _ = unsafe { DeleteObject(mem_bmp.into()) };
    }
    if !mem_dc.is_invalid() {
        let _ = unsafe { DeleteDC(mem_dc) };
    }
    let _ = unsafe { EndPaint(hwnd, &ps) };
}

unsafe extern "system" fn startup_paint_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid: usize,
    dwrefdata: usize,
) -> LRESULT {
    use std::sync::atomic::Ordering;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_ERASEBKGND, WM_PAINT};

    if dwrefdata != 0 {
        let state_ptr = dwrefdata as *const StartupPaintState;
        if msg == WM_NCDESTROY {
            let state = unsafe { &*state_ptr };
            if !state.removed.swap(true, Ordering::AcqRel) {
                let _ =
                    unsafe { RemoveWindowSubclass(hwnd, Some(startup_paint_subclass_proc), uid) };
                unsafe { drop(Arc::from_raw(state_ptr)) };
            }
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }
        let state = unsafe { &*state_ptr };
        if !state.removed.load(Ordering::Acquire) {
            if msg == WM_ERASEBKGND {
                return LRESULT(1);
            }
            if msg == WM_PAINT {
                paint_startup_surface(hwnd, state);
                return LRESULT(0);
            }
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

const TOUCHPAD_PINCH_SUBCLASS_ID: usize = 0x514C_5054;

struct TouchpadPinchState {
    ctrl_key_pressed: Arc<std::sync::atomic::AtomicBool>,
    removed: std::sync::atomic::AtomicBool,
    on_pinch: Box<dyn Fn(f32, [f32; 2]) + Send + Sync>,
}

pub struct TouchpadPinchHook {
    hwnd: HWND,
    state: Arc<TouchpadPinchState>,
}

impl Drop for TouchpadPinchHook {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        use windows::Win32::UI::Shell::RemoveWindowSubclass;

        if !self.state.removed.swap(true, Ordering::AcqRel) {
            let raw_ptr = Arc::as_ptr(&self.state);
            let _ = unsafe {
                RemoveWindowSubclass(
                    self.hwnd,
                    Some(touchpad_pinch_subclass_proc),
                    TOUCHPAD_PINCH_SUBCLASS_ID,
                )
            };
            unsafe { drop(Arc::from_raw(raw_ptr)) };
        }
    }
}

pub fn install_touchpad_pinch_hook(
    raw_hwnd: isize,
    ctrl_key_pressed: Arc<std::sync::atomic::AtomicBool>,
    on_pinch: impl Fn(f32, [f32; 2]) + Send + Sync + 'static,
) -> Option<TouchpadPinchHook> {
    use std::sync::atomic::AtomicBool;
    use windows::Win32::UI::Shell::SetWindowSubclass;

    let hwnd = HWND(raw_hwnd as *mut std::ffi::c_void);
    let state = Arc::new(TouchpadPinchState {
        ctrl_key_pressed,
        removed: AtomicBool::new(false),
        on_pinch: Box::new(on_pinch),
    });
    let raw_ptr = Arc::into_raw(Arc::clone(&state)) as usize;
    let ok = unsafe {
        SetWindowSubclass(
            hwnd,
            Some(touchpad_pinch_subclass_proc),
            TOUCHPAD_PINCH_SUBCLASS_ID,
            raw_ptr,
        )
    }
    .as_bool();
    if ok {
        Some(TouchpadPinchHook { hwnd, state })
    } else {
        unsafe { drop(Arc::from_raw(raw_ptr as *const TouchpadPinchState)) };
        None
    }
}

unsafe extern "system" fn touchpad_pinch_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    uid: usize,
    dwrefdata: usize,
) -> windows::Win32::Foundation::LRESULT {
    use std::sync::atomic::Ordering;
    use windows::Win32::Foundation::{LRESULT, POINT};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::System::SystemServices::MK_CONTROL;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_MOUSEWHEEL, WM_NCDESTROY};

    if dwrefdata != 0 {
        let state_ptr = dwrefdata as *const TouchpadPinchState;
        if msg == WM_NCDESTROY {
            let state = unsafe { &*state_ptr };
            if !state.removed.swap(true, Ordering::AcqRel) {
                let _ =
                    unsafe { RemoveWindowSubclass(hwnd, Some(touchpad_pinch_subclass_proc), uid) };
                unsafe { drop(Arc::from_raw(state_ptr)) };
            }
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }
        if msg == WM_MOUSEWHEEL {
            let state = unsafe { &*state_ptr };
            let keys = (wparam.0 & 0xFFFF) as u32;
            let has_mk_control = (keys & MK_CONTROL.0) != 0;
            if has_mk_control && !state.ctrl_key_pressed.load(Ordering::Relaxed) {
                let z_delta = ((wparam.0 >> 16) as u16 as i16) as f32 / 120.0;
                if z_delta.is_finite() && z_delta != 0.0 {
                    let mut pt = POINT {
                        x: (lparam.0 & 0xFFFF) as u16 as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
                    };
                    if unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
                        (state.on_pinch)(z_delta, [pt.x as f32, pt.y as f32]);
                        return LRESULT(0);
                    }
                }
            }
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

const MAX_MONITOR_ICC_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ICC_PATH_WCHARS: usize = 32_768;

fn monitor_device_info(window_hwnd: Option<isize>) -> Option<(String, Vec<u16>)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW, MonitorFromPoint,
        MonitorFromWindow,
    };

    let hmonitor = unsafe {
        match window_hwnd {
            Some(raw) if raw != 0 => {
                MonitorFromWindow(HWND(raw as *mut c_void), MONITOR_DEFAULTTOPRIMARY)
            }
            _ => MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY),
        }
    };
    if hmonitor.is_invalid() {
        return None;
    }

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let ok = unsafe { GetMonitorInfoW(hmonitor, (&raw mut info).cast::<MONITORINFO>()) };
    if !ok.as_bool() {
        return None;
    }

    let nul_pos = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    if nul_pos == 0 {
        return None;
    }
    let slice = &info.szDevice[..nul_pos];
    let device_name = String::from_utf16_lossy(slice);
    let mut wide = Vec::with_capacity(nul_pos + 1);
    wide.extend_from_slice(slice);
    wide.push(0);
    Some((device_name, wide))
}

pub fn query_monitor_device_name(window_hwnd: Option<isize>) -> Option<String> {
    monitor_device_info(window_hwnd).map(|(name, _)| name)
}

fn query_windows_color_directory() -> Option<PathBuf> {
    use windows::Win32::UI::ColorSystem::GetColorDirectoryW;

    let mut byte_len: u32 = 0;
    let _ = unsafe { GetColorDirectoryW(PCWSTR::null(), None, &mut byte_len) };
    if byte_len == 0 {
        return None;
    }
    let wchar_len = (byte_len as usize).div_ceil(2).min(MAX_ICC_PATH_WCHARS);
    let mut buf = vec![0u16; wchar_len];
    let mut actual_bytes = (buf.len() * 2) as u32;
    let ok = unsafe {
        GetColorDirectoryW(
            PCWSTR::null(),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut actual_bytes,
        )
    };
    if !ok.as_bool() {
        return None;
    }
    let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if nul_pos == 0 {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buf[..nul_pos])))
}

pub fn query_monitor_icc_profile(window_hwnd: Option<isize>) -> Option<MonitorIccProfile> {
    use windows::Win32::Graphics::Gdi::{CreateDCW, DeleteDC, HDC};
    use windows::Win32::UI::ColorSystem::GetICMProfileW;

    let (device_name, device_wide) = monitor_device_info(window_hwnd)?;

    struct DcGuard(HDC);
    impl Drop for DcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { DeleteDC(self.0) };
            }
        }
    }

    let hdc = unsafe {
        CreateDCW(
            w!("DISPLAY"),
            PCWSTR(device_wide.as_ptr()),
            PCWSTR::null(),
            None,
        )
    };
    if hdc.is_invalid() {
        return None;
    }
    let _dc_guard = DcGuard(hdc);

    let mut wchar_len: u32 = 0;
    let _ = unsafe { GetICMProfileW(hdc, &mut wchar_len, None) };
    if wchar_len == 0 || (wchar_len as usize) > MAX_ICC_PATH_WCHARS {
        return None;
    }

    let mut buf = vec![0u16; wchar_len as usize];
    let ok = unsafe { GetICMProfileW(hdc, &mut wchar_len, Some(PWSTR(buf.as_mut_ptr()))) };
    if !ok.as_bool() {
        return None;
    }

    let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if nul_pos == 0 {
        return None;
    }
    let raw_path = PathBuf::from(OsString::from_wide(&buf[..nul_pos]));
    let profile_path = if raw_path.is_absolute() {
        raw_path
    } else if let Some(color_dir) = query_windows_color_directory() {
        color_dir.join(raw_path)
    } else {
        raw_path
    };

    let meta = std::fs::metadata(&profile_path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_MONITOR_ICC_FILE_BYTES {
        return None;
    }
    let icc_bytes = std::fs::read(&profile_path).ok()?;
    if icc_bytes.is_empty() {
        return None;
    }

    Some(MonitorIccProfile {
        device_name,
        profile_path,
        icc_bytes,
    })
}

pub fn format_open_command(exe: &Path, arg: &str) -> String {
    format!("\"{}\" \"{}\"", exe.display(), arg)
}

pub fn format_icon_location(exe: &Path) -> String {
    format!("{},0", exe.display())
}

/// Returns the embedded Win32 `.ico` resource ID (`101..=121`) for an image extension.
pub fn icon_resource_id_for_extension(ext: &str) -> u16 {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => 101,
        "png" | "apng" => 102,
        "gif" => 103,
        "webp" => 104,
        "jxl" => 105,
        "avif" => 106,
        "heic" | "heif" | "hif" => 107,
        "bmp" | "dib" => 108,
        "tif" | "tiff" => 109,
        "svg" | "svgz" => 110,
        "ico" | "cur" => 111,
        "tga" => 112,
        "pcx" => 113,
        "ppm" | "pgm" | "pbm" | "pnm" => 114,
        "qoi" => 115,
        "exr" => 116,
        "hdr" => 117,
        "dds" => 118,
        "dng" | "cr2" | "cr3" | "nef" | "arw" | "orf" | "raf" | "rw2" => 119,
        "jxr" | "wdp" => 120,
        _ => 121,
    }
}

/// Formats a Windows `DefaultIcon` registry value pointing to an explicit resource ID (`,-<id>`).
pub fn format_icon_resource_location(exe: &Path, resource_id: u16) -> String {
    format!("{},-{resource_id}", exe.display())
}

/// Queries `HKCU\Control Panel\Desktop` for the active wallpaper scaling style.
pub fn query_desktop_wallpaper_style() -> Option<WallpaperStyle> {
    let style = reg_read_hkcu_sz(r"Control Panel\Desktop", Some("WallpaperStyle"))
        .unwrap_or_else(|| "0".to_owned());
    let tile = reg_read_hkcu_sz(r"Control Panel\Desktop", Some("TileWallpaper"))
        .unwrap_or_else(|| "0".to_owned());
    WallpaperStyle::from_registry_values(&style, &tile)
}

/// Queries `HKCU\Control Panel\Colors` for the desktop background RGB color.
pub fn query_desktop_background_color() -> Option<[u8; 3]> {
    let raw = reg_read_hkcu_sz(r"Control Panel\Colors", Some("Background"))?;
    super::parse_windows_rgb(&raw)
}

/// Sets `HKCU\Control Panel\Desktop` scaling values and applies `image_path` as wallpaper.
pub fn set_desktop_wallpaper(image_path: &Path, style: WallpaperStyle) -> Result<(), String> {
    if !image_path.is_file() {
        return Err(format!(
            "wallpaper image not found: {}",
            image_path.display()
        ));
    }
    let clean_path = strip_verbatim_prefix(image_path);
    let wide_path: Vec<u16> = clean_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();

    let (style_val, tile_val) = style.registry_values();
    reg_write_hkcu_sz(r"Control Panel\Desktop", Some("WallpaperStyle"), style_val)?;
    reg_write_hkcu_sz(r"Control Panel\Desktop", Some("TileWallpaper"), tile_val)?;

    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide_path.as_ptr() as *mut c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    }
    .map_err(|err| format!("SystemParametersInfoW(SPI_SETDESKWALLPAPER) failed: {err}"))
}

struct RegKeyGuard(HKEY);
impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn reg_create_hkcu(subkey: &str) -> Result<RegKeyGuard, String> {
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_ok() {
        Ok(RegKeyGuard(hkey))
    } else {
        Err(format!(
            "failed to create HKCU\\{subkey}: {}",
            status.to_hresult()
        ))
    }
}

fn reg_set_sz(key: HKEY, name: Option<&str>, val: &str) -> Result<(), String> {
    let name_w: Option<Vec<u16>> = name.map(|n| n.encode_utf16().chain(Some(0)).collect());
    let name_ptr = match &name_w {
        Some(v) => PCWSTR(v.as_ptr()),
        None => PCWSTR::null(),
    };
    let val_w: Vec<u16> = val.encode_utf16().chain(Some(0)).collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(
            val_w.as_ptr().cast::<u8>(),
            val_w.len() * std::mem::size_of::<u16>(),
        )
    };
    let status = unsafe { RegSetValueExW(key, name_ptr, Some(0), REG_SZ, Some(bytes)) };
    if status.is_ok() {
        Ok(())
    } else {
        Err(format!("RegSetValueExW failed: {}", status.to_hresult()))
    }
}

fn reg_write_hkcu_sz(subkey: &str, name: Option<&str>, val: &str) -> Result<(), String> {
    let key = reg_create_hkcu(subkey)?;
    reg_set_sz(key.0, name, val)
}

fn reg_read_hkcu_sz(subkey: &str, name: Option<&str>) -> Option<String> {
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let mut hkey = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    }
    .is_err()
    {
        return None;
    }
    let _guard = RegKeyGuard(hkey);

    let name_w: Option<Vec<u16>> = name.map(|n| n.encode_utf16().chain(Some(0)).collect());
    let name_ptr = match &name_w {
        Some(v) => PCWSTR(v.as_ptr()),
        None => PCWSTR::null(),
    };
    let mut ty = REG_VALUE_TYPE::default();
    let mut byte_len = 0u32;
    if unsafe {
        RegQueryValueExW(
            hkey,
            name_ptr,
            None,
            Some(&mut ty),
            None,
            Some(&mut byte_len),
        )
    }
    .is_err()
        || byte_len == 0
    {
        return None;
    }
    let u16_len = (byte_len as usize).div_ceil(2);
    let mut buf = vec![0u16; u16_len];
    if unsafe {
        RegQueryValueExW(
            hkey,
            name_ptr,
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr().cast::<u8>()),
            Some(&mut byte_len),
        )
    }
    .is_err()
    {
        return None;
    }
    let valid_u16 = (byte_len as usize) / 2;
    let slice = &buf[..valid_u16.min(buf.len())];
    let trimmed = slice
        .iter()
        .position(|&c| c == 0)
        .map_or(slice, |end| &slice[..end]);
    Some(String::from_utf16_lossy(trimmed))
}

fn reg_value_exists_hkcu(subkey: &str, name: &str) -> bool {
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let mut hkey = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    }
    .is_err()
    {
        return false;
    }
    let _guard = RegKeyGuard(hkey);

    let name_w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    unsafe { RegQueryValueExW(hkey, PCWSTR(name_w.as_ptr()), None, None, None, None) }.is_ok()
}

fn reg_delete_hkcu_tree(subkey: &str) -> Result<(), String> {
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr())) };
    if status.is_ok() || status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        Err(format!(
            "failed to remove HKCU\\{subkey}: {}",
            status.to_hresult()
        ))
    }
}

fn reg_delete_hkcu_value(subkey: &str, name: &str) -> Result<(), String> {
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let mut hkey = HKEY::default();
    let open_status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_WRITE,
            &mut hkey,
        )
    };
    if open_status == ERROR_FILE_NOT_FOUND || open_status == ERROR_PATH_NOT_FOUND {
        return Ok(());
    }
    if open_status.is_err() {
        return Err(format!(
            "failed to open HKCU\\{subkey}: {}",
            open_status.to_hresult()
        ));
    }
    let _guard = RegKeyGuard(hkey);
    let name_w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let status = unsafe { RegDeleteValueW(hkey, PCWSTR(name_w.as_ptr())) };
    if status.is_ok() || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!(
            "failed to remove value HKCU\\{subkey}\\{name}: {}",
            status.to_hresult()
        ))
    }
}

fn current_exe_clean() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .map_err(|err| format!("failed to locate current executable: {err}"))?;
    Ok(strip_verbatim_prefix(&exe))
}

pub fn query_filesystem_metadata(path: &Path) -> Option<super::FileSystemMeta> {
    let meta = std::fs::metadata(path).ok()?;
    let link_meta = std::fs::symlink_metadata(path).ok();
    let symlink_target = link_meta
        .as_ref()
        .filter(|m| m.file_type().is_symlink())
        .and_then(|_| std::fs::read_link(path).ok())
        .map(|target| strip_verbatim_prefix(&target).display().to_string());

    let raw_attrs = link_meta
        .as_ref()
        .map(MetadataExt::file_attributes)
        .unwrap_or_else(|| meta.file_attributes());
    let mut attributes = Vec::new();
    for (flag, label) in [
        (0x0001u32, "Read-Only"),
        (0x0002, "Hidden"),
        (0x0004, "System"),
        (0x0020, "Archive"),
        (0x0800, "Compressed"),
        (0x4000, "Encrypted"),
        (0x0200, "Sparse"),
        (0x0100, "Temporary"),
        (0x1000, "Offline"),
        (0x2000, "Not Indexed"),
        (0x0400, "Reparse Point"),
    ] {
        if raw_attrs & flag != 0 {
            attributes.push(label);
        }
    }
    if attributes.is_empty() {
        attributes.push("Normal");
    }

    Some(super::FileSystemMeta {
        created: meta.created().ok().and_then(format_system_time_local),
        modified: meta.modified().ok().and_then(format_system_time_local),
        accessed: meta.accessed().ok().and_then(format_system_time_local),
        exact_bytes: meta.len(),
        attributes,
        symlink_target,
    })
}

fn format_system_time_local(time: SystemTime) -> Option<String> {
    const WINDOWS_TO_UNIX_EPOCH_SECS: u64 = 11_644_473_600;
    let since_unix = time.duration_since(UNIX_EPOCH).ok()?;
    let total_secs = since_unix
        .as_secs()
        .checked_add(WINDOWS_TO_UNIX_EPOCH_SECS)?;
    let ticks = total_secs
        .checked_mul(10_000_000)?
        .checked_add(u64::from(since_unix.subsec_nanos() / 100))?;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
    ))
}

pub fn query_windows_integration_status() -> WindowsIntegrationStatus {
    let exe_clean = current_exe_clean().unwrap_or_default();
    let exe_path = exe_clean.display().to_string();
    let expected_1 = format_open_command(&exe_clean, "%1");

    let img_cmd = reg_read_hkcu_sz(r"Software\Classes\Quicklime.png\shell\open\command", None);
    let reg_app = reg_read_hkcu_sz(r"Software\RegisteredApplications", Some("Quicklime"));
    let images_registered = img_cmd.is_some() && reg_app.is_some();
    let images_path_matches = img_cmd
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case(&expected_1));
    let videos_up_to_date = SUPPORTED_VIDEO_EXTENSIONS.iter().all(|&ext| {
        let prog_id = format!("Quicklime.{ext}");
        let cmd_matches = reg_read_hkcu_sz(
            &format!(r"Software\Classes\{prog_id}\shell\open\command"),
            None,
        )
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case(&expected_1));
        let open_with_exists = reg_value_exists_hkcu(
            &format!(r"Software\Classes\.{ext}\OpenWithProgids"),
            &prog_id,
        );
        let supported_exists = reg_value_exists_hkcu(
            r"Software\Classes\Applications\quicklime.exe\SupportedTypes",
            &format!(".{ext}"),
        );
        cmd_matches && open_with_exists && supported_exists
    });
    let images_needs_refresh = images_registered && images_path_matches && !videos_up_to_date;

    let arch_cmd = reg_read_hkcu_sz(
        r"Software\Classes\SystemFileAssociations\.zip\shell\Quicklime\command",
        None,
    );
    let archive_menu_registered = arch_cmd.is_some();
    let archive_menu_path_matches = arch_cmd
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case(&expected_1));

    let folder_cmd = reg_read_hkcu_sz(r"Software\Classes\Directory\shell\Quicklime\command", None);
    let folder_menu_registered = folder_cmd.is_some();
    let folder_menu_path_matches = folder_cmd
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case(&expected_1));

    WindowsIntegrationStatus {
        exe_path,
        images_registered,
        images_path_matches,
        images_needs_refresh,
        archive_menu_registered,
        archive_menu_path_matches,
        folder_menu_registered,
        folder_menu_path_matches,
    }
}

pub fn set_image_associations(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = current_exe_clean()?;
        let open_cmd = format_open_command(&exe, "%1");

        reg_write_hkcu_sz(
            r"Software\Quicklime\Capabilities",
            Some("ApplicationName"),
            "Quicklime",
        )?;
        reg_write_hkcu_sz(
            r"Software\Quicklime\Capabilities",
            Some("ApplicationDescription"),
            "Fast darkroom image & archive viewer",
        )?;
        reg_write_hkcu_sz(
            r"Software\RegisteredApplications",
            Some("Quicklime"),
            r"Software\Quicklime\Capabilities",
        )?;

        reg_write_hkcu_sz(
            r"Software\Classes\Applications\quicklime.exe",
            Some("FriendlyAppName"),
            "Quicklime",
        )?;
        reg_write_hkcu_sz(
            r"Software\Classes\Applications\quicklime.exe\shell\open\command",
            None,
            &open_cmd,
        )?;

        for &ext in SUPPORTED_IMAGE_EXTENSIONS {
            let prog_id = format!("Quicklime.{ext}");
            let prog_key = format!(r"Software\Classes\{prog_id}");
            let upper = ext.to_ascii_uppercase();
            let icon_loc = format_icon_resource_location(&exe, icon_resource_id_for_extension(ext));
            reg_write_hkcu_sz(&prog_key, None, &format!("{upper} Image (Quicklime)"))?;
            reg_write_hkcu_sz(&format!(r"{prog_key}\DefaultIcon"), None, &icon_loc)?;
            reg_write_hkcu_sz(&format!(r"{prog_key}\shell\open\command"), None, &open_cmd)?;
            reg_write_hkcu_sz(
                &format!(r"Software\Classes\.{ext}\OpenWithProgids"),
                Some(&prog_id),
                "",
            )?;
            reg_write_hkcu_sz(
                r"Software\Classes\Applications\quicklime.exe\SupportedTypes",
                Some(&format!(".{ext}")),
                "",
            )?;
            reg_write_hkcu_sz(
                r"Software\Quicklime\Capabilities\FileAssociations",
                Some(&format!(".{ext}")),
                &prog_id,
            )?;
        }

        // Register Open With entries for supported videos without adding them to
        // Capabilities\FileAssociations so Quicklime stays secondary to dedicated video players.
        let app_icon_loc = format_icon_location(&exe);
        for &ext in SUPPORTED_VIDEO_EXTENSIONS {
            let prog_id = format!("Quicklime.{ext}");
            let prog_key = format!(r"Software\Classes\{prog_id}");
            let upper = ext.to_ascii_uppercase();
            reg_write_hkcu_sz(&prog_key, None, &format!("{upper} Video (Quicklime)"))?;
            reg_write_hkcu_sz(&format!(r"{prog_key}\DefaultIcon"), None, &app_icon_loc)?;
            reg_write_hkcu_sz(&format!(r"{prog_key}\shell\open\command"), None, &open_cmd)?;
            reg_write_hkcu_sz(
                &format!(r"Software\Classes\.{ext}\OpenWithProgids"),
                Some(&prog_id),
                "",
            )?;
            reg_write_hkcu_sz(
                r"Software\Classes\Applications\quicklime.exe\SupportedTypes",
                Some(&format!(".{ext}")),
                "",
            )?;
        }
    } else {
        reg_delete_hkcu_value(r"Software\RegisteredApplications", "Quicklime")?;
        reg_delete_hkcu_tree(r"Software\Quicklime\Capabilities")?;
        reg_delete_hkcu_tree(r"Software\Classes\Applications\quicklime.exe")?;
        for &ext in SUPPORTED_IMAGE_EXTENSIONS
            .iter()
            .chain(SUPPORTED_VIDEO_EXTENSIONS.iter())
        {
            let prog_id = format!("Quicklime.{ext}");
            reg_delete_hkcu_tree(&format!(r"Software\Classes\{prog_id}"))?;
            reg_delete_hkcu_value(
                &format!(r"Software\Classes\.{ext}\OpenWithProgids"),
                &prog_id,
            )?;
        }
    }

    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

pub fn set_archive_context_menu(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = current_exe_clean()?;
        let open_cmd = format_open_command(&exe, "%1");
        let icon_loc = format_icon_location(&exe);
        for &ext in SUPPORTED_ARCHIVE_EXTENSIONS {
            let shell_key =
                format!(r"Software\Classes\SystemFileAssociations\.{ext}\shell\Quicklime");
            reg_write_hkcu_sz(&shell_key, None, "Open with Quicklime")?;
            reg_write_hkcu_sz(&shell_key, Some("Icon"), &icon_loc)?;
            reg_write_hkcu_sz(&format!(r"{shell_key}\command"), None, &open_cmd)?;
        }
    } else {
        for &ext in SUPPORTED_ARCHIVE_EXTENSIONS {
            reg_delete_hkcu_tree(&format!(
                r"Software\Classes\SystemFileAssociations\.{ext}\shell\Quicklime"
            ))?;
        }
    }

    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

pub fn set_folder_context_menu(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = current_exe_clean()?;
        let cmd_item = format_open_command(&exe, "%1");
        let cmd_bg = format_open_command(&exe, "%V");
        let icon_loc = format_icon_location(&exe);

        reg_write_hkcu_sz(
            r"Software\Classes\Directory\shell\Quicklime",
            None,
            "Open in Quicklime",
        )?;
        reg_write_hkcu_sz(
            r"Software\Classes\Directory\shell\Quicklime",
            Some("Icon"),
            &icon_loc,
        )?;
        reg_write_hkcu_sz(
            r"Software\Classes\Directory\shell\Quicklime\command",
            None,
            &cmd_item,
        )?;

        reg_write_hkcu_sz(
            r"Software\Classes\Directory\Background\shell\Quicklime",
            None,
            "Open in Quicklime",
        )?;
        reg_write_hkcu_sz(
            r"Software\Classes\Directory\Background\shell\Quicklime",
            Some("Icon"),
            &icon_loc,
        )?;
        reg_write_hkcu_sz(
            r"Software\Classes\Directory\Background\shell\Quicklime\command",
            None,
            &cmd_bg,
        )?;
    } else {
        reg_delete_hkcu_tree(r"Software\Classes\Directory\shell\Quicklime")?;
        reg_delete_hkcu_tree(r"Software\Classes\Directory\Background\shell\Quicklime")?;
    }

    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

pub fn open_windows_default_apps() -> Result<(), String> {
    let hinst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:defaultapps"),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as usize) > 32 {
        Ok(())
    } else {
        Err("could not open Windows Default Apps settings".to_owned())
    }
}

pub(super) fn open_with_default_app(path: &Path) -> Result<(), String> {
    let stripped = strip_verbatim_prefix(path);
    let wide: Vec<u16> = stripped.as_os_str().encode_wide().chain(Some(0)).collect();
    let hinst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as usize) > 32 {
        Ok(())
    } else {
        Err(format!(
            "Could not open {} in default player",
            stripped.display()
        ))
    }
}

pub fn open_external_url(url: &str) -> Result<(), String> {
    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let hinst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as usize) > 32 {
        Ok(())
    } else {
        Err("could not open URL in default application".to_owned())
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

const SINGLE_INSTANCE_CLASS: PCWSTR = w!("QuicklimeSingleInstanceClass");
const SINGLE_INSTANCE_WINDOW: &str = "QuicklimeSingleInstanceWindow";
const SINGLE_INSTANCE_MUTEX: PCWSTR = w!("Local\\Quicklime_SingleInstance_Gate_v1");
const SINGLE_INSTANCE_IPC_MAGIC: usize = 0x514C_4950;
const SINGLE_INSTANCE_ACK: usize = 1;
const MAX_SINGLE_INSTANCE_PAYLOAD_BYTES: usize = 65_536;

type SingleInstanceCallback = Box<dyn Fn(Option<PathBuf>) + Send + Sync>;

thread_local! {
    // Each listener owns one message window on a dedicated thread.
    static SINGLE_INSTANCE_CALLBACK: std::cell::OnceCell<SingleInstanceCallback> = const { std::cell::OnceCell::new() };
}

pub enum SingleInstanceAcquire {
    ForwardedToExisting,
    Primary(Option<SingleInstanceServer>),
}

pub struct SingleInstanceServer {
    hwnd_raw: isize,
    thread: Option<JoinHandle<()>>,
}

impl Drop for SingleInstanceServer {
    fn drop(&mut self) {
        if self.hwnd_raw != 0 {
            let hwnd = HWND(self.hwnd_raw as *mut c_void);
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct StartupGateMutex {
    handle: HANDLE,
    locked: bool,
}

impl StartupGateMutex {
    fn acquire(name: PCWSTR) -> Option<Self> {
        let handle = unsafe { CreateMutexW(None, false, name) }.ok()?;
        let wait = unsafe { WaitForSingleObject(handle, 2000) };
        let locked = wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED;
        if !locked {
            let _ = unsafe { CloseHandle(handle) };
            return None;
        }
        Some(Self { handle, locked })
    }
}

impl Drop for StartupGateMutex {
    fn drop(&mut self) {
        if self.locked {
            let _ = unsafe { ReleaseMutex(self.handle) };
        }
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

fn ensure_single_instance_class_registered() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(single_instance_wnd_proc),
            lpszClassName: SINGLE_INSTANCE_CLASS,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }
    });
}

unsafe extern "system" fn single_instance_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            let cds_ptr = lparam.0 as *const COPYDATASTRUCT;
            if cds_ptr.is_null() {
                return LRESULT(0);
            }
            let cds = unsafe { &*cds_ptr };
            if cds.dwData != SINGLE_INSTANCE_IPC_MAGIC {
                return LRESULT(0);
            }
            let cb = cds.cbData as usize;
            if cb > MAX_SINGLE_INSTANCE_PAYLOAD_BYTES || !cb.is_multiple_of(2) {
                return LRESULT(0);
            }
            let path = if cb == 0 {
                None
            } else if cds.lpData.is_null() {
                return LRESULT(0);
            } else {
                let bytes = unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cb) };
                let wide: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_ne_bytes(*pair))
                    .collect();
                if wide.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(OsString::from_wide(&wide)))
                }
            };

            SINGLE_INSTANCE_CALLBACK.with(|slot| {
                let Some(callback) = slot.get() else {
                    return LRESULT(0);
                };
                callback(path);
                LRESULT(SINGLE_INSTANCE_ACK as isize)
            })
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_NCDESTROY => unsafe {
            PostQuitMessage(0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn single_instance_window(window_name: &str) -> Option<HWND> {
    let title_wide: Vec<u16> = window_name.encode_utf16().chain(Some(0)).collect();
    unsafe {
        FindWindowExW(
            Some(HWND_MESSAGE),
            None,
            SINGLE_INSTANCE_CLASS,
            PCWSTR(title_wide.as_ptr()),
        )
    }
    .ok()
    .filter(|hwnd| !hwnd.0.is_null())
}

fn try_send_to_window(target_hwnd: HWND, open_path: Option<&Path>) -> bool {
    let mut target_pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(target_hwnd, Some(&mut target_pid));
        if target_pid != 0 {
            let _ = AllowSetForegroundWindow(target_pid);
        }
    }

    let wide_payload: Vec<u16> = match open_path {
        Some(p) => {
            let abs = if p.is_absolute() {
                p.to_path_buf()
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(p))
                    .unwrap_or_else(|_| p.to_path_buf())
            };
            abs.as_os_str().encode_wide().collect()
        }
        None => Vec::new(),
    };

    let cb_data = wide_payload.len().saturating_mul(2);
    if cb_data > MAX_SINGLE_INSTANCE_PAYLOAD_BYTES {
        return false;
    }

    let cds = COPYDATASTRUCT {
        dwData: SINGLE_INSTANCE_IPC_MAGIC,
        cbData: cb_data as u32,
        lpData: if wide_payload.is_empty() {
            std::ptr::null_mut()
        } else {
            wide_payload.as_ptr() as *mut c_void
        },
    };

    let mut result = 0usize;
    let send_res = unsafe {
        SendMessageTimeoutW(
            target_hwnd,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            3000,
            Some(&mut result),
        )
    };
    send_res.0 != 0 && result == SINGLE_INSTANCE_ACK
}

fn spawn_single_instance_listener(
    window_name: &str,
    on_request: impl Fn(Option<PathBuf>) + Send + Sync + 'static,
) -> Option<SingleInstanceServer> {
    ensure_single_instance_class_registered();
    let title_wide: Vec<u16> = window_name.encode_utf16().chain(Some(0)).collect();
    // The listener must hand off its window before it can enter the message loop.
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);

    let thread = thread::Builder::new()
        .name("quicklime-single-instance".to_owned())
        .spawn(move || {
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    SINGLE_INSTANCE_CLASS,
                    PCWSTR(title_wide.as_ptr()),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
            };
            let Ok(hwnd) = hwnd else {
                return;
            };
            SINGLE_INSTANCE_CALLBACK.with(|slot| {
                slot.get_or_init(|| Box::new(on_request));
            });
            if ready_tx.send(hwnd.0 as isize).is_err() {
                let _ = unsafe { DestroyWindow(hwnd) };
                return;
            }

            let mut msg = MSG::default();
            loop {
                let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                if res.0 <= 0 {
                    break;
                }
                unsafe {
                    DispatchMessageW(&msg);
                }
            }
        })
        .ok()?;

    let hwnd_raw = ready_rx.recv_timeout(Duration::from_secs(2)).ok()?;
    Some(SingleInstanceServer {
        hwnd_raw,
        thread: Some(thread),
    })
}

pub fn acquire_single_instance(
    open_path: Option<&Path>,
    on_request: impl Fn(Option<PathBuf>) + Send + Sync + 'static,
) -> SingleInstanceAcquire {
    acquire_single_instance_named(SINGLE_INSTANCE_WINDOW, open_path, on_request)
}

fn acquire_single_instance_named(
    window_name: &str,
    open_path: Option<&Path>,
    on_request: impl Fn(Option<PathBuf>) + Send + Sync + 'static,
) -> SingleInstanceAcquire {
    let gate = StartupGateMutex::acquire(SINGLE_INSTANCE_MUTEX);
    if let Some(hwnd) = single_instance_window(window_name) {
        return if try_send_to_window(hwnd, open_path) {
            SingleInstanceAcquire::ForwardedToExisting
        } else {
            SingleInstanceAcquire::Primary(None)
        };
    }
    let server = gate
        .as_ref()
        .and_then(|_| spawn_single_instance_listener(window_name, on_request));
    SingleInstanceAcquire::Primary(server)
}

pub fn start_single_instance_listener(
    on_request: impl Fn(Option<PathBuf>) + Send + Sync + 'static,
) -> Option<SingleInstanceServer> {
    let _gate = StartupGateMutex::acquire(SINGLE_INSTANCE_MUTEX)?;
    if single_instance_window(SINGLE_INSTANCE_WINDOW).is_some() {
        return None;
    }
    spawn_single_instance_listener(SINGLE_INSTANCE_WINDOW, on_request)
}

pub fn bring_window_to_foreground(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    let hwnd = HWND(raw_hwnd as *mut c_void);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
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

    #[test]
    fn rename_file_no_replace_allows_case_only_and_rejects_collisions() {
        use super::{
            format_icon_location, format_icon_resource_location, format_open_command,
            icon_resource_id_for_extension, rename_file_no_replace,
        };
        use crate::source::{SUPPORTED_IMAGE_EXTENSIONS, SUPPORTED_VIDEO_EXTENSIONS};

        let unique = format!(
            "quicklime_rename_win_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let upper = dir.join("Photo_01.PNG");
        let lower = dir.join("photo_01.png");
        std::fs::write(&upper, b"image-bytes").expect("write upper");
        rename_file_no_replace(&upper, &lower).expect("case-only rename should succeed");

        let exact_names: Vec<String> = std::fs::read_dir(&dir)
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(exact_names, vec!["photo_01.png".to_owned()]);

        let other = dir.join("existing.png");
        std::fs::write(&other, b"do-not-clobber").expect("write existing");
        let collision = rename_file_no_replace(&lower, &other);
        assert!(collision.is_err(), "collision must be rejected atomically");
        assert_eq!(
            std::fs::read(&other).expect("existing untouched"),
            b"do-not-clobber"
        );
        assert_eq!(
            std::fs::read(&lower).expect("source untouched"),
            b"image-bytes"
        );

        let exe = Path::new(r"C:\Apps\Quicklime\quicklime.exe");
        assert_eq!(
            format_open_command(exe, "%1"),
            r#""C:\Apps\Quicklime\quicklime.exe" "%1""#
        );
        assert_eq!(
            format_icon_location(exe),
            r"C:\Apps\Quicklime\quicklime.exe,0"
        );
        assert_eq!(
            format_icon_resource_location(exe, icon_resource_id_for_extension("png")),
            r"C:\Apps\Quicklime\quicklime.exe,-102"
        );
        assert_eq!(
            format_icon_resource_location(exe, icon_resource_id_for_extension("JPG")),
            r"C:\Apps\Quicklime\quicklime.exe,-101"
        );
        for &ext in SUPPORTED_IMAGE_EXTENSIONS {
            let id = icon_resource_id_for_extension(ext);
            assert!(
                (101..=121).contains(&id),
                "unexpected icon resource id {id} for {ext}"
            );
            assert!(
                !SUPPORTED_VIDEO_EXTENSIONS
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(ext)),
                "image and video extensions must not overlap ({ext})"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_filesystem_metadata_reports_timestamps_size_and_attributes() {
        let unique = format!(
            "quicklime_fs_meta_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("sample.png");
        std::fs::write(&file, b"0123456789").expect("write sample file");

        let mut perms = std::fs::metadata(&file).expect("stat file").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&file, perms).expect("set readonly");

        let meta = super::query_filesystem_metadata(&file).expect("query metadata");
        assert_eq!(meta.exact_bytes, 10);
        assert!(meta.created.is_some());
        assert!(meta.modified.is_some());
        assert!(meta.attributes.contains(&"Read-Only"));

        let mut rw = std::fs::metadata(&file).expect("stat file").permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rw.set_readonly(false);
        let _ = std::fs::set_permissions(&file, rw);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_instance_ipc_forwards_paths_and_focus_requests() {
        use std::sync::mpsc;
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        let unique_name = format!(
            "QuicklimeSingleInstanceTest_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let (tx, rx) = mpsc::channel();
        let primary = match super::acquire_single_instance_named(&unique_name, None, move |req| {
            let _ = tx.send(req);
        }) {
            super::SingleInstanceAcquire::Primary(Some(server)) => server,
            _ => panic!("expected primary server for unique test window name"),
        };

        let sample_path = PathBuf::from(r"C:\Photos\日本語_shot.png");
        let forwarded =
            super::acquire_single_instance_named(&unique_name, Some(&sample_path), |_| {});
        assert!(matches!(
            forwarded,
            super::SingleInstanceAcquire::ForwardedToExisting
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("primary should receive forwarded path"),
            Some(sample_path)
        );

        let oversized = PathBuf::from("a".repeat(super::MAX_SINGLE_INSTANCE_PAYLOAD_BYTES));
        assert!(matches!(
            super::acquire_single_instance_named(&unique_name, Some(&oversized), |_| {}),
            super::SingleInstanceAcquire::Primary(None)
        ));
        let hwnd = super::single_instance_window(&unique_name).unwrap();
        assert!(super::try_send_to_window(hwnd, None));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("primary should receive focus-only request"),
            None
        );

        drop(primary);
        assert!(super::single_instance_window(&unique_name).is_none());
    }

    #[test]
    fn startup_preview_bitmap_converts_rgba_to_bgra_and_rejects_bad_lengths() {
        assert!(super::build_startup_preview_bitmap(0, 1, &[]).is_none());
        assert!(super::build_startup_preview_bitmap(2, 2, &[0u8; 4]).is_none());

        // Pixel 0: opaque red (200, 40, 10, 255) -> BGRA [10, 40, 200, 255]
        // Pixel 1: fully transparent (255, 0, 0, 0) -> composited onto dark checkerboard cell (30, 32, 37)
        let rgba = [200, 40, 10, 255, 255, 0, 0, 0];
        let bmp = super::build_startup_preview_bitmap(2, 1, &rgba).expect("valid preview bitmap");
        assert_eq!((bmp.orig_width, bmp.orig_height), (2, 1));
        assert_eq!((bmp.bmp_width, bmp.bmp_height), (2, 1));
        assert_eq!(&bmp.bgra[0..4], &[10, 40, 200, 255]);
        assert_eq!(&bmp.bgra[4..8], &[37, 32, 30, 255]);
    }
}
