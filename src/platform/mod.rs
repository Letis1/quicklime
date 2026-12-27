#[cfg(windows)]
mod print_windows;
#[cfg(windows)]
mod windows;

use std::fmt;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};

use crate::ops::{PaperSize, PrintOrientation, PrintSettings, SourcePixelRect};
use crate::source::FolderSortOrder;

/// Filesystem attributes and local timestamps displayed in the File Info panel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileSystemMeta {
    pub created: Option<String>,
    pub modified: Option<String>,
    pub accessed: Option<String>,
    pub exact_bytes: u64,
    pub attributes: Vec<&'static str>,
    pub symlink_target: Option<String>,
}

/// Handle to a file sent to the OS Recycle Bin, used to restore it accurately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecycledItem {
    pub original_path: PathBuf,
    pub recycled_path: PathBuf,
}

/// Outcome of attempting to move a disk file to the OS Recycle Bin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecycleOutcome {
    Recycled(RecycledItem),
    RecycledWithoutRestoreId,
    NotRecyclable(String),
}

/// Failure modes when restoring a previously recycled file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreError {
    NotFoundInRecycleBin(String),
    Collision(String),
    Other(String),
}

impl fmt::Display for RestoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFoundInRecycleBin(msg) | Self::Collision(msg) | Self::Other(msg) => {
                f.write_str(msg)
            }
        }
    }
}

impl std::error::Error for RestoreError {}

/// Decoded or encoded image payload read from the OS clipboard.
#[derive(Debug, Clone)]
pub enum ClipboardContent {
    Png(Vec<u8>),
    Rgba {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    Files(Vec<PathBuf>),
}

/// Windows desktop wallpaper scaling and tiling styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperStyle {
    Fill,
    Fit,
    Stretch,
    Tile,
    Center,
}

impl WallpaperStyle {
    pub const ALL: [Self; 5] = [
        Self::Fill,
        Self::Fit,
        Self::Stretch,
        Self::Tile,
        Self::Center,
    ];

    /// Human-readable label shown in menus and toast confirmations.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fill => "Fill",
            Self::Fit => "Fit",
            Self::Stretch => "Stretch",
            Self::Tile => "Tile",
            Self::Center => "Center",
        }
    }

    /// Registry `(WallpaperStyle, TileWallpaper)` strings under `HKCU\Control Panel\Desktop`.
    pub fn registry_values(self) -> (&'static str, &'static str) {
        match self {
            Self::Fill => ("10", "0"),
            Self::Fit => ("6", "0"),
            Self::Stretch => ("2", "0"),
            Self::Tile => ("0", "1"),
            Self::Center => ("0", "0"),
        }
    }

    /// Maps Windows `(WallpaperStyle, TileWallpaper)` registry strings back to a [`WallpaperStyle`].
    pub fn from_registry_values(style: &str, tile: &str) -> Option<Self> {
        if tile.trim() == "1" {
            return Some(Self::Tile);
        }
        match style.trim() {
            "10" => Some(Self::Fill),
            "6" => Some(Self::Fit),
            "2" => Some(Self::Stretch),
            "0" => Some(Self::Center),
            _ => None,
        }
    }
}

pub(crate) fn parse_windows_rgb(raw: &str) -> Option<[u8; 3]> {
    let mut parts = raw.split_whitespace();
    let r = parts.next()?.parse::<u8>().ok()?;
    let g = parts.next()?.parse::<u8>().ok()?;
    let b = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([r, g, b])
}

/// Queries the current user's configured desktop wallpaper scaling style.
pub fn query_desktop_wallpaper_style() -> Option<WallpaperStyle> {
    #[cfg(windows)]
    {
        windows::query_desktop_wallpaper_style()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Queries the current user's desktop solid background RGB color.
pub fn query_desktop_background_color() -> Option<[u8; 3]> {
    #[cfg(windows)]
    {
        windows::query_desktop_background_color()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Installed OS printer descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrinterInfo {
    pub name: String,
    pub is_default: bool,
}

/// Complete payload submitted to the background OS printing worker.
#[derive(Debug, Clone)]
pub struct PrintJob {
    pub document_name: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub settings: PrintSettings,
    pub devmode: Option<Vec<u8>>,
}

/// Result of submitting a print job to the OS spooler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrintJobOutcome {
    Submitted { printer_name: String, copies: u16 },
    Cancelled,
}

/// Updated native printer configuration returned from the OS Printer Properties dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrinterPropertiesResult {
    pub devmode: Vec<u8>,
    pub orientation: Option<PrintOrientation>,
    pub paper_size: Option<PaperSize>,
    pub copies: Option<u16>,
}

/// Enumerates locally installed and connected printers, with the default printer first.
pub fn enumerate_printers() -> Vec<PrinterInfo> {
    #[cfg(windows)]
    {
        print_windows::enumerate_printers()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Opens the native OS printer preferences dialog for `printer_name`.
pub fn open_printer_properties(
    owner_hwnd: Option<isize>,
    printer_name: &str,
    settings: &PrintSettings,
    existing_devmode: Option<&[u8]>,
) -> Result<Option<PrinterPropertiesResult>, String> {
    #[cfg(windows)]
    {
        print_windows::open_printer_properties(owner_hwnd, printer_name, settings, existing_devmode)
    }
    #[cfg(not(windows))]
    {
        let _ = (owner_hwnd, printer_name, settings, existing_devmode);
        Err("Printer Properties is only supported on Windows".to_owned())
    }
}

/// Submits an RGBA8 image print job to the selected OS printer (safe to run off the UI thread).
pub fn print_image(job: PrintJob) -> Result<PrintJobOutcome, String> {
    #[cfg(windows)]
    {
        print_windows::print_image(job)
    }
    #[cfg(not(windows))]
    {
        let _ = job;
        Err("Printing is only supported on Windows".to_owned())
    }
}

/// Converts a sub-rectangle of `RGBA8` pixels into bottom-up 4-byte-padded 24-bit BGR composited over white.
pub fn rgba_subrect_to_bgr24(
    width: u32,
    height: u32,
    rgba: &[u8],
    rect: SourcePixelRect,
) -> Result<Vec<u8>, String> {
    let _expected = validated_rgba_len(width, height, rgba)?;
    if rect.width == 0
        || rect.height == 0
        || rect.x.saturating_add(rect.width) > width
        || rect.y.saturating_add(rect.height) > height
    {
        return Err("print crop sub-rectangle is out of image bounds".to_owned());
    }

    let row_bytes = (rect.width as usize)
        .checked_mul(3)
        .ok_or_else(|| "print DIB row width overflow".to_owned())?;
    let row_stride = (row_bytes + 3) & !3;
    let total_size = row_stride
        .checked_mul(rect.height as usize)
        .ok_or_else(|| "print DIB byte size overflow".to_owned())?;
    let mut bgr = Vec::with_capacity(total_size);

    let padding = row_stride - row_bytes;
    let src_w = width as usize;
    let rx = rect.x as usize;
    let rw = rect.width as usize;
    let ry_start = rect.y as usize;
    let ry_end = ry_start + rect.height as usize;

    for y in (ry_start..ry_end).rev() {
        let row_offset = (y * src_w + rx) * 4;
        let src_row = &rgba[row_offset..row_offset + rw * 4];
        for px in src_row.as_chunks::<4>().0 {
            let a = u16::from(px[3]);
            let inv = 255 - a;
            let r = ((u16::from(px[0]) * a + 255 * inv + 127) / 255) as u8;
            let g = ((u16::from(px[1]) * a + 255 * inv + 127) / 255) as u8;
            let b = ((u16::from(px[2]) * a + 255 * inv + 127) / 255) as u8;
            bgr.push(b);
            bgr.push(g);
            bgr.push(r);
        }
        bgr.extend(std::iter::repeat_n(0u8, padding));
    }

    Ok(bgr)
}

/// Applies an image file on disk as the current user's desktop wallpaper.
pub fn set_desktop_wallpaper(image_path: &Path, style: WallpaperStyle) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::set_desktop_wallpaper(image_path, style)
    }
    #[cfg(not(windows))]
    {
        let _ = (image_path, style);
        Err("desktop wallpaper is only supported on Windows".to_string())
    }
}

/// Result of a native OS drag-out operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutOutcome {
    Copied,
    Cancelled,
}

/// Publishes pre-encoded PNG and 24-bit DIB payloads to the OS clipboard cleanly.
pub fn publish_encoded_to_clipboard(
    owner_hwnd: Option<isize>,
    png_bytes: &[u8],
    dib_bytes: &[u8],
) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::publish_encoded_to_clipboard(owner_hwnd, png_bytes, dib_bytes)
    }
    #[cfg(not(windows))]
    {
        let _ = (owner_hwnd, png_bytes, dib_bytes);
        Err("clipboard copy is only supported on Windows".to_string())
    }
}

/// Copies an RGBA8 image to the OS clipboard as both lossless PNG and 24-bit DIB.
#[allow(dead_code)]
pub fn copy_rgba_to_clipboard(
    owner_hwnd: Option<isize>,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let png_bytes = encode_rgba_to_png(width, height, rgba)?;
    let dib_bytes = rgba_to_dib24(width, height, rgba)?;
    publish_encoded_to_clipboard(owner_hwnd, &png_bytes, &dib_bytes)
}

/// Reads an image or file list from the OS clipboard if any supported format is present.
pub fn read_from_clipboard() -> Result<Option<ClipboardContent>, String> {
    #[cfg(windows)]
    {
        windows::read_from_clipboard()
    }
    #[cfg(not(windows))]
    {
        Err("clipboard paste is only supported on Windows".to_string())
    }
}

/// Starts a copy-only native OLE drag-out operation for `path`.
pub fn start_file_drag_out(path: &Path) -> Result<DragOutOutcome, String> {
    #[cfg(windows)]
    {
        windows::start_file_drag_out(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("drag-out is only supported on Windows".to_string())
    }
}

/// Moves `path` to the OS Recycle Bin without permanent-delete fallback.
pub fn move_to_recycle_bin(path: &Path) -> Result<RecycleOutcome, String> {
    #[cfg(windows)]
    {
        windows::move_to_recycle_bin(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("Recycle Bin delete is only supported on Windows".to_string())
    }
}

/// Restores `item` from the OS Recycle Bin back to its original path.
pub fn restore_from_recycle_bin(item: &RecycledItem) -> Result<PathBuf, RestoreError> {
    #[cfg(windows)]
    {
        windows::restore_from_recycle_bin(item)
    }
    #[cfg(not(windows))]
    {
        let _ = item;
        Err(RestoreError::Other(
            "Recycle Bin restore is only supported on Windows".to_string(),
        ))
    }
}

/// Permanently deletes `path` from disk.
pub fn delete_permanently(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
    if meta.is_dir() || std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(format!("refusing to delete directory: {}", path.display()));
    }
    std::fs::remove_file(path)
        .map_err(|err| format!("failed to permanently delete {}: {err}", path.display()))
}

/// Current per-user Windows Shell registration state for the active executable.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowsIntegrationStatus {
    pub exe_path: String,
    pub images_registered: bool,
    pub images_path_matches: bool,
    pub images_needs_refresh: bool,
    pub archive_menu_registered: bool,
    pub archive_menu_path_matches: bool,
    pub folder_menu_registered: bool,
    pub folder_menu_path_matches: bool,
}

/// Displays a native modal OS error dialog for unrecoverable startup/runtime failures.
pub fn show_fatal_error_dialog(title: &str, message: &str) {
    #[cfg(windows)]
    windows::show_fatal_error_dialog(title, message);
    #[cfg(not(windows))]
    eprintln!("{title}: {message}");
}

/// Active display monitor's ICC color profile read from the OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorIccProfile {
    pub device_name: String,
    pub profile_path: PathBuf,
    pub icc_bytes: Vec<u8>,
}

/// Queries the OS display device name for the monitor containing `window_hwnd` (or primary).
pub fn query_monitor_device_name(window_hwnd: Option<isize>) -> Option<String> {
    #[cfg(windows)]
    {
        windows::query_monitor_device_name(window_hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = window_hwnd;
        None
    }
}

/// Queries the active display ICC profile for the monitor containing `window_hwnd` (or primary).
pub fn query_monitor_icc_profile(window_hwnd: Option<isize>) -> Option<MonitorIccProfile> {
    #[cfg(windows)]
    {
        windows::query_monitor_icc_profile(window_hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = window_hwnd;
        None
    }
}

/// Cloaks or uncloaks a window so it can be shown and rendered before the user sees it.
/// Returns `false` when cloaking is unsupported or failed.
pub fn set_window_cloaked(raw_hwnd: isize, cloaked: bool) -> bool {
    #[cfg(windows)]
    {
        windows::set_window_cloaked(raw_hwnd, cloaked)
    }
    #[cfg(not(windows))]
    {
        let _ = (raw_hwnd, cloaked);
        false
    }
}

/// Applies native dark titlebar chrome before the window is revealed.
pub fn apply_dark_window_chrome(raw_hwnd: isize) {
    #[cfg(windows)]
    windows::apply_dark_window_chrome(raw_hwnd);
    #[cfg(not(windows))]
    let _ = raw_hwnd;
}

/// Layout parameters mirrored by the pre-GPU GDI startup surface so the handoff is seamless.
#[derive(Debug, Clone, Copy)]
pub struct StartupChromeLayout {
    pub scale_factor: f32,
    pub fullscreen: bool,
    pub files_sidebar_open: bool,
    pub files_sidebar_width: f32,
    pub info_panel_open: bool,
    pub info_panel_width: f32,
    pub zoom_mode: crate::render::ZoomMode,
    pub smooth_scaling: bool,
}

/// RAII handle for the pre-GPU native startup paint overlay (removed once `wgpu` presents frame 1).
pub struct StartupPaintOverlay {
    #[cfg(windows)]
    inner: windows::StartupPaintOverlay,
}

impl StartupPaintOverlay {
    /// Updates panel/zoom layout used to paint the pre-GPU darkroom surface.
    pub fn set_layout(&self, layout: StartupChromeLayout) {
        #[cfg(windows)]
        self.inner.set_layout(layout);
        #[cfg(not(windows))]
        let _ = layout;
    }

    /// Displays a decoded RGBA8 image immediately via native GDI before `wgpu` finishes booting.
    pub fn set_preview_frame(&self, width: u32, height: u32, rgba: &[u8], repaint_now: bool) {
        #[cfg(windows)]
        self.inner
            .set_preview_frame(width, height, rgba, repaint_now);
        #[cfg(not(windows))]
        let _ = (width, height, rgba, repaint_now);
    }

    /// Clears any displayed pre-GPU image preview.
    pub fn clear_preview_frame(&self) {
        #[cfg(windows)]
        self.inner.clear_preview_frame();
    }

    /// Triggers an immediate synchronous paint before revealing the window.
    pub fn force_paint_now(&self) {
        #[cfg(windows)]
        self.inner.force_paint_now();
    }
}

/// Installs a pre-GPU darkroom paint overlay on `raw_hwnd` so the window can show immediately
/// without flashing white while `wgpu` initializes asynchronously.
pub fn install_startup_paint_overlay(
    raw_hwnd: isize,
    layout: StartupChromeLayout,
) -> Option<StartupPaintOverlay> {
    #[cfg(windows)]
    {
        windows::install_startup_paint_overlay(raw_hwnd, layout)
            .map(|inner| StartupPaintOverlay { inner })
    }
    #[cfg(not(windows))]
    {
        let _ = (raw_hwnd, layout);
        None
    }
}

/// RAII handle for the single-instance IPC listener.
pub struct SingleInstanceServer {
    #[cfg(windows)]
    _inner: windows::SingleInstanceServer,
}

/// Result of attempting to acquire or hand off to a single-instance Quicklime window.
pub enum SingleInstanceAcquire {
    /// Another running instance accepted the request and will open/focus.
    ForwardedToExisting,
    /// This process is the active listener (or fallback if IPC could not initialize).
    Primary(Option<SingleInstanceServer>),
}

/// Either forwards `open_path` to an existing single-instance Quicklime process or starts listening.
pub fn acquire_single_instance(
    open_path: Option<&Path>,
    on_request: impl Fn(Option<PathBuf>) + Send + Sync + 'static,
) -> SingleInstanceAcquire {
    #[cfg(windows)]
    {
        match windows::acquire_single_instance(open_path, on_request) {
            windows::SingleInstanceAcquire::ForwardedToExisting => {
                SingleInstanceAcquire::ForwardedToExisting
            }
            windows::SingleInstanceAcquire::Primary(server) => {
                SingleInstanceAcquire::Primary(server.map(|_inner| SingleInstanceServer { _inner }))
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (open_path, on_request);
        SingleInstanceAcquire::Primary(None)
    }
}

/// Starts a single-instance IPC listener at runtime without exiting if another already exists.
pub fn start_single_instance_listener(
    on_request: impl Fn(Option<PathBuf>) + Send + Sync + 'static,
) -> Option<SingleInstanceServer> {
    #[cfg(windows)]
    {
        windows::start_single_instance_listener(on_request)
            .map(|_inner| SingleInstanceServer { _inner })
    }
    #[cfg(not(windows))]
    {
        let _ = on_request;
        None
    }
}

/// Restores (if minimized) and brings `raw_hwnd` to the foreground.
pub fn bring_window_to_foreground(raw_hwnd: isize) {
    #[cfg(windows)]
    windows::bring_window_to_foreground(raw_hwnd);
    #[cfg(not(windows))]
    let _ = raw_hwnd;
}

/// RAII handle for the OS precision-touchpad pinch-to-zoom window hook.
pub struct TouchpadPinchHook {
    #[cfg(windows)]
    _inner: windows::TouchpadPinchHook,
}

/// Installs a window hook capturing Windows Precision Touchpad `WM_MOUSEWHEEL` pinch events
/// carrying `MK_CONTROL` without a physical Ctrl key press.
pub fn install_touchpad_pinch_hook(
    raw_hwnd: isize,
    ctrl_key_pressed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    on_pinch: impl Fn(f32, [f32; 2]) + Send + Sync + 'static,
) -> Option<TouchpadPinchHook> {
    #[cfg(windows)]
    {
        windows::install_touchpad_pinch_hook(raw_hwnd, ctrl_key_pressed, on_pinch)
            .map(|_inner| TouchpadPinchHook { _inner })
    }
    #[cfg(not(windows))]
    {
        let _ = (raw_hwnd, ctrl_key_pressed, on_pinch);
        None
    }
}

/// Atomically renames `old_path` to `new_path` without overwriting a different existing file.
pub fn rename_file_no_replace(old_path: &Path, new_path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::rename_file_no_replace(old_path, new_path)
    }
    #[cfg(not(windows))]
    {
        if old_path != new_path && std::fs::symlink_metadata(new_path).is_ok() {
            return Err(format!(
                "A file named \"{}\" already exists.",
                new_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
            ));
        }
        std::fs::rename(old_path, new_path)
            .map_err(|err| format!("failed to rename {}: {err}", old_path.display()))
    }
}

/// Atomically moves `tmp_path` onto `target_path`, replacing any existing file at `target_path`.
pub fn replace_file_atomic(tmp_path: &Path, target_path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::replace_file_atomic(tmp_path, target_path)
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(tmp_path, target_path)
            .map_err(|err| format!("failed to replace {}: {err}", target_path.display()))
    }
}

/// Opens the system file manager with `path` selected.
pub fn reveal_in_explorer(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::reveal_in_explorer(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("Reveal in Explorer is only supported on Windows".to_owned())
    }
}

/// Launches `path` with the OS default application.
pub fn open_with_default_app(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::open_with_default_app(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("Open in default application is only supported on Windows".to_owned())
    }
}

/// Queries native filesystem timestamps, exact byte size, attribute flags, and symlink target.
pub fn query_filesystem_metadata(path: &Path) -> Option<FileSystemMeta> {
    #[cfg(windows)]
    {
        windows::query_filesystem_metadata(path)
    }
    #[cfg(not(windows))]
    {
        let meta = std::fs::metadata(path).ok()?;
        let symlink_target = std::fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.file_type().is_symlink())
            .and_then(|_| std::fs::read_link(path).ok())
            .map(|p| p.display().to_string());
        let mut attributes = Vec::new();
        if meta.permissions().readonly() {
            attributes.push("Read-Only");
        }
        if attributes.is_empty() {
            attributes.push("Normal");
        }
        Some(FileSystemMeta {
            created: None,
            modified: None,
            accessed: None,
            exact_bytes: meta.len(),
            attributes,
            symlink_target,
        })
    }
}

/// Queries per-user Windows Shell integration status against the running executable.
pub fn query_windows_integration_status() -> WindowsIntegrationStatus {
    #[cfg(windows)]
    {
        windows::query_windows_integration_status()
    }
    #[cfg(not(windows))]
    {
        WindowsIntegrationStatus::default()
    }
}

/// Registers or unregisters per-user (`HKCU`) Quicklime image associations and video Open With entries.
pub fn set_image_associations(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::set_image_associations(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("Windows file associations are only supported on Windows".to_owned())
    }
}

/// Registers or unregisters the non-intrusive per-user archive right-click menu entry.
pub fn set_archive_context_menu(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::set_archive_context_menu(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("Windows Explorer context menu integration is only supported on Windows".to_owned())
    }
}

/// Registers or unregisters the per-user folder right-click menu entry.
pub fn set_folder_context_menu(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::set_folder_context_menu(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("Windows Explorer context menu integration is only supported on Windows".to_owned())
    }
}

/// Opens the Windows Default Apps settings page.
pub fn open_windows_default_apps() -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::open_windows_default_apps()
    }
    #[cfg(not(windows))]
    {
        Err("Windows Default Apps settings are only supported on Windows".to_owned())
    }
}

/// Returns true only for well-formed `http://`, `https://`, or `mailto:` URLs safe to launch.
pub fn is_safe_external_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > 4096
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }

    let lower_prefix_matches = |prefix: &str| {
        url.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    };

    if lower_prefix_matches("https://") || lower_prefix_matches("http://") {
        let after_scheme = if lower_prefix_matches("https://") {
            &url[8..]
        } else {
            &url[7..]
        };
        let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = authority.rsplit('@').next().unwrap_or("");
        let host = if host_port.starts_with('[') {
            host_port
                .split(']')
                .next()
                .map(|s| s.trim_start_matches('['))
                .unwrap_or("")
        } else {
            host_port.split(':').next().unwrap_or("")
        };
        return !host.is_empty() && !host.contains('\\') && !host.starts_with('.');
    }

    if lower_prefix_matches("mailto:") {
        let rest = &url[7..];
        let target = rest.split('?').next().unwrap_or("");
        return !target.is_empty() && target.contains('@') && !target.contains(['/', '\\', ':']);
    }

    false
}

/// Launches an external `http://`, `https://`, or `mailto:` URL in the OS default handler.
pub fn open_external_url(url: &str) -> Result<(), String> {
    if !is_safe_external_url(url) {
        return Err("Refusing to open unsupported or unsafe URL scheme.".to_owned());
    }
    #[cfg(windows)]
    {
        windows::open_external_url(url)
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        Err("opening external URLs is only supported on Windows".to_owned())
    }
}

/// Queries any open Windows Explorer window displaying `dir` for its active sort order.
pub fn query_explorer_sort_order(dir: &Path) -> Option<FolderSortOrder> {
    #[cfg(windows)]
    {
        windows::query_explorer_sort_order(dir)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

/// Watches a directory for file additions, deletions, renames, or edits until dropped.
pub struct FolderWatcher {
    #[cfg(windows)]
    _inner: windows::WindowsFolderWatcher,
}

impl FolderWatcher {
    /// Starts watching `dir` in the background and invokes `on_change` when contents change.
    pub fn start(dir: &Path, on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        #[cfg(windows)]
        {
            Ok(Self {
                _inner: windows::WindowsFolderWatcher::start(dir, on_change)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (dir, on_change);
            Err("folder watching is only supported on Windows".to_string())
        }
    }
}

/// Sanitizes an arbitrary entry name or virtual path into a safe single Windows filename.
pub fn sanitize_drag_filename(raw: &str, fallback: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();

    while cleaned.ends_with(['.', ' ']) {
        cleaned.pop();
    }
    cleaned = cleaned.trim_start().to_string();

    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return fallback.to_string();
    }

    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_uppercase();
    let is_reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        cleaned.insert(0, '_');
    }

    cleaned
}

/// Encodes tightly packed `RGBA8` pixels as a PNG byte buffer.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = validated_rgba_len(width, height, rgba)?;
    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new(Cursor::new(&mut png_bytes));
    encoder
        .write_image(&rgba[..expected], width, height, ColorType::Rgba8.into())
        .map_err(|err| format!("failed to encode PNG: {err}"))?;
    Ok(png_bytes)
}

/// Encodes `RGBA8` pixels as a bottom-up 24-bit `CF_DIB` payload, compositing alpha over white.
pub fn rgba_to_dib24(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let _expected = validated_rgba_len(width, height, rgba)?;
    let row_bytes = (width as usize)
        .checked_mul(3)
        .ok_or_else(|| "DIB row width overflow".to_string())?;
    let row_stride = (row_bytes + 3) & !3;
    let image_size = row_stride
        .checked_mul(height as usize)
        .ok_or_else(|| "DIB image byte size overflow".to_string())?;
    let image_size_u32 = u32::try_from(image_size)
        .map_err(|_| "DIB image exceeds 4 GiB header limit".to_string())?;
    let width_i32 = i32::try_from(width).map_err(|_| "DIB width exceeds i32 range".to_string())?;
    let height_i32 =
        i32::try_from(height).map_err(|_| "DIB height exceeds i32 range".to_string())?;

    const HEADER_SIZE: usize = 40;
    let total_size = HEADER_SIZE
        .checked_add(image_size)
        .ok_or_else(|| "DIB total size overflow".to_string())?;
    let mut dib = Vec::with_capacity(total_size);

    dib.extend_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
    dib.extend_from_slice(&width_i32.to_le_bytes());
    dib.extend_from_slice(&height_i32.to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&24u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&image_size_u32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    let padding = row_stride - row_bytes;
    let w = width as usize;
    let h = height as usize;
    for y in (0..h).rev() {
        let src_row = &rgba[y * w * 4..(y + 1) * w * 4];
        for px in src_row.as_chunks::<4>().0 {
            let a = px[3] as u16;
            let inv = 255 - a;
            let r = ((px[0] as u16 * a + 255 * inv + 127) / 255) as u8;
            let g = ((px[1] as u16 * a + 255 * inv + 127) / 255) as u8;
            let b = ((px[2] as u16 * a + 255 * inv + 127) / 255) as u8;
            dib.push(b);
            dib.push(g);
            dib.push(r);
        }
        dib.extend(std::iter::repeat_n(0u8, padding));
    }

    Ok(dib)
}

/// Decodes a `CF_DIB` or `CF_DIBV5` buffer into tightly packed `RGBA8` pixels.
pub fn dib_to_rgba(dib: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if dib.len() < 40 {
        return Err("clipboard DIB header is truncated".to_string());
    }

    let header_size = read_u32_le(dib, 0)? as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err(format!("unsupported DIB header size {header_size}"));
    }

    let raw_width = read_i32_le(dib, 4)?;
    let raw_height = read_i32_le(dib, 8)?;
    if raw_width <= 0 || raw_height == 0 || raw_height == i32::MIN {
        return Err(format!("invalid DIB dimensions {raw_width}x{raw_height}"));
    }
    let width = raw_width as u32;
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs();

    let bit_count = read_u16_le(dib, 14)?;
    let compression = read_u32_le(dib, 16)?;
    let clr_used = read_u32_le(dib, 32)?;

    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;
    if compression != BI_RGB && compression != BI_BITFIELDS {
        return Err(format!("unsupported DIB compression mode {compression}"));
    }
    if bit_count != 24 && bit_count != 32 {
        return Err(format!("unsupported DIB bit depth {bit_count}bpp"));
    }

    let (masks, mask_bytes_after_header, has_explicit_alpha_mask) = if compression == BI_BITFIELDS {
        if header_size >= 56 {
            // BITMAPV4HEADER / BITMAPV5HEADER include channel masks inside the header starting at offset 40.
            let alpha = if header_size >= 108 {
                read_u32_le(dib, 52)?
            } else {
                0
            };
            (
                [
                    read_u32_le(dib, 40)?,
                    read_u32_le(dib, 44)?,
                    read_u32_le(dib, 48)?,
                    alpha,
                ],
                0usize,
                header_size >= 108 && alpha != 0,
            )
        } else {
            // Legacy 40-byte BITMAPINFOHEADER stores 3 RGB DWORD masks immediately after the header.
            if dib.len() < header_size + 12 {
                return Err("clipboard DIB missing BI_BITFIELDS masks".to_string());
            }
            (
                [
                    read_u32_le(dib, header_size)?,
                    read_u32_le(dib, header_size + 4)?,
                    read_u32_le(dib, header_size + 8)?,
                    0,
                ],
                12usize,
                false,
            )
        }
    } else if header_size >= 108 {
        let alpha = read_u32_le(dib, 52)?;
        if alpha != 0 {
            ([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, alpha], 0usize, true)
        } else {
            (
                [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000],
                0usize,
                false,
            )
        }
    } else {
        (
            [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000],
            0usize,
            false,
        )
    };

    let palette_bytes = (clr_used as usize)
        .checked_mul(4)
        .ok_or_else(|| "DIB palette size overflow".to_string())?;
    let pixel_offset = header_size
        .checked_add(mask_bytes_after_header)
        .and_then(|v| v.checked_add(palette_bytes))
        .ok_or_else(|| "DIB pixel offset overflow".to_string())?;

    let row_bits = (width as usize)
        .checked_mul(bit_count as usize)
        .ok_or_else(|| "DIB row size overflow".to_string())?;
    let row_stride = row_bits.div_ceil(32) * 4;
    let total_pixel_bytes = row_stride
        .checked_mul(height as usize)
        .ok_or_else(|| "DIB total pixel byte overflow".to_string())?;
    let needed = pixel_offset
        .checked_add(total_pixel_bytes)
        .ok_or_else(|| "DIB byte length overflow".to_string())?;
    if dib.len() < needed {
        return Err("clipboard DIB pixel data is truncated".to_string());
    }

    let out_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "decoded RGBA buffer size overflow".to_string())?;
    if out_len > crate::codec::MAX_DECODED_IMAGE_BYTES {
        return Err("clipboard image exceeds 256 MiB limit".to_string());
    }

    let mut rgba = vec![0u8; out_len];
    let w = width as usize;
    let h = height as usize;
    let pixels = &dib[pixel_offset..];
    let mut saw_nonzero_alpha = false;

    for y in 0..h {
        let src_y = if top_down { y } else { h - 1 - y };
        let src_row =
            &pixels[src_y * row_stride..src_y * row_stride + w * (bit_count as usize / 8)];
        let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];

        if bit_count == 24 {
            for (src, dst) in src_row
                .as_chunks::<3>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
            saw_nonzero_alpha = true;
        } else {
            for (src, dst) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                let raw = u32::from_le_bytes(*src);
                dst[0] = extract_channel(raw, masks[0]);
                dst[1] = extract_channel(raw, masks[1]);
                dst[2] = extract_channel(raw, masks[2]);
                let alpha = if masks[3] != 0 {
                    extract_channel(raw, masks[3])
                } else {
                    255
                };
                if alpha != 0 {
                    saw_nonzero_alpha = true;
                }
                dst[3] = alpha;
            }
        }
    }

    // Only promote all-zero alpha for layouts without an explicit V4/V5 alpha mask
    // (common for legacy 32-bit BGRX screenshots).
    if bit_count == 32 && !saw_nonzero_alpha && !has_explicit_alpha_mask {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    Ok((width, height, rgba))
}

fn validated_rgba_len(width: u32, height: u32, rgba: &[u8]) -> Result<usize, String> {
    if width == 0 || height == 0 {
        return Err("image dimensions must be non-zero".to_string());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "image byte size overflow".to_string())?;
    if rgba.len() < expected {
        return Err(format!(
            "RGBA pixel buffer too small ({} < {expected})",
            rgba.len()
        ));
    }
    Ok(expected)
}

fn extract_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let shifted_mask = mask >> shift;
    let value = (pixel & mask) >> shift;
    if shifted_mask == 255 {
        value as u8
    } else {
        ((value as u64 * 255 + (shifted_mask as u64 / 2)) / shifted_mask as u64) as u8
    }
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let slice: [u8; 2] = bytes
        .get(offset..offset + 2)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| "unexpected end of DIB header".to_string())?;
    Ok(u16::from_le_bytes(slice))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice: [u8; 4] = bytes
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| "unexpected end of DIB header".to_string())?;
    Ok(u32::from_le_bytes(slice))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Result<i32, String> {
    let slice: [u8; 4] = bytes
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| "unexpected end of DIB header".to_string())?;
    Ok(i32::from_le_bytes(slice))
}

#[cfg(test)]
mod tests {
    use super::{dib_to_rgba, rgba_to_dib24, sanitize_drag_filename};

    #[test]
    fn dib24_round_trip_odd_width_and_alpha_over_white() {
        // 3x2 image: 24-bit stride must pad 9 bytes per row to 12 bytes.
        let rgba = vec![
            255, 0, 0, 255, // row 0: red
            0, 255, 0, 255, // green
            0, 0, 255, 0, // transparent -> white (255,255,255)
            10, 20, 30, 255, // row 1: dark
            0, 0, 0, 128, // half-transparent black -> ~127 grey over white
            200, 150, 100, 255,
        ];
        let dib = rgba_to_dib24(3, 2, &rgba).expect("encode 24-bit DIB");
        assert_eq!(dib.len(), 40 + 12 * 2);

        let (w, h, decoded) = dib_to_rgba(&dib).expect("decode 24-bit DIB");
        assert_eq!((w, h), (3, 2));
        assert_eq!(
            &decoded[0..12],
            &[255, 0, 0, 255, 0, 255, 0, 255, 255, 255, 255, 255]
        );
        assert_eq!(&decoded[12..16], &[10, 20, 30, 255]);
        assert_eq!(decoded[16], 127);
        assert_eq!(decoded[17], 127);
        assert_eq!(decoded[18], 127);
        assert_eq!(decoded[19], 255);
        assert_eq!(&decoded[20..24], &[200, 150, 100, 255]);
    }

    #[test]
    fn dib32_top_down_bgrx_zero_alpha_promotes_to_opaque() {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&(-1i32).to_le_bytes()); // top-down 2x1
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&8u32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        // B, G, R, A=0 for both pixels
        dib.extend_from_slice(&[50, 100, 200, 0, 10, 20, 30, 0]);

        let (w, h, rgba) = dib_to_rgba(&dib).expect("decode top-down 32-bit DIB");
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![200, 100, 50, 255, 30, 20, 10, 255]);
    }

    #[test]
    fn dib32_bitfields_after_header_decodes_rgb() {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dib.extend_from_slice(&4u32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        // Masks: R=0x000000FF, G=0x0000FF00, B=0x00FF0000
        dib.extend_from_slice(&0x0000_00FFu32.to_le_bytes());
        dib.extend_from_slice(&0x0000_FF00u32.to_le_bytes());
        dib.extend_from_slice(&0x00FF_0000u32.to_le_bytes());
        // Pixel bytes in RGBA order
        dib.extend_from_slice(&[42, 84, 126, 0]);

        let (w, h, rgba) = dib_to_rgba(&dib).expect("decode BI_BITFIELDS DIB");
        assert_eq!((w, h), (1, 1));
        assert_eq!(rgba, vec![42, 84, 126, 255]);
    }

    #[test]
    fn dibv5_explicit_alpha_mask_preserves_transparent_pixels() {
        let mut dib = vec![0u8; 124];
        dib[0..4].copy_from_slice(&124u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib[8..12].copy_from_slice(&1i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dib[20..24].copy_from_slice(&4u32.to_le_bytes());
        dib[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        dib[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        dib[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        dib[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV4AlphaMask
        // BGRA transparent red: [B=0, G=0, R=255, A=0]
        dib.extend_from_slice(&[0, 0, 255, 0]);

        let (w, h, rgba) = dib_to_rgba(&dib).expect("decode DIBV5 with explicit alpha mask");
        assert_eq!((w, h), (1, 1));
        assert_eq!(rgba, vec![255, 0, 0, 0]);
    }

    #[test]
    fn dibv5_color_table_offsets_pixel_data() {
        let mut dib = vec![0u8; 124];
        dib[0..4].copy_from_slice(&124u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib[8..12].copy_from_slice(&1i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dib[20..24].copy_from_slice(&4u32.to_le_bytes());
        dib[32..36].copy_from_slice(&1u32.to_le_bytes()); // biClrUsed = 1 (4-byte palette)
        dib[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        dib[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        dib[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        dib[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        // Dummy 4-byte palette entry followed by BGRA pixel [B=10, G=20, R=30, A=255]
        dib.extend_from_slice(&[0, 0, 0, 0, 10, 20, 30, 255]);

        let (w, h, rgba) = dib_to_rgba(&dib).expect("decode DIBV5 with color table");
        assert_eq!((w, h), (1, 1));
        assert_eq!(rgba, vec![30, 20, 10, 255]);
    }

    #[test]
    fn sanitize_drag_filename_handles_paths_reserved_and_chars() {
        assert_eq!(
            sanitize_drag_filename("folder/sub/img:1*?.png", "fallback.png"),
            "img_1__.png"
        );
        assert_eq!(
            sanitize_drag_filename("CON.png", "fallback.png"),
            "_CON.png"
        );
        assert_eq!(
            sanitize_drag_filename("  ...  ", "fallback.png"),
            "fallback.png"
        );
        assert_eq!(
            sanitize_drag_filename("image.webp. ", "fallback.png"),
            "image.webp"
        );
    }

    #[test]
    fn wallpaper_style_registry_mappings_match_windows_values() {
        use super::WallpaperStyle;

        assert_eq!(WallpaperStyle::Fill.registry_values(), ("10", "0"));
        assert_eq!(WallpaperStyle::Fit.registry_values(), ("6", "0"));
        assert_eq!(WallpaperStyle::Stretch.registry_values(), ("2", "0"));
        assert_eq!(WallpaperStyle::Tile.registry_values(), ("0", "1"));
        assert_eq!(WallpaperStyle::Center.registry_values(), ("0", "0"));

        for style in WallpaperStyle::ALL {
            let (s, t) = style.registry_values();
            assert_eq!(WallpaperStyle::from_registry_values(s, t), Some(style));
        }
        assert_eq!(
            WallpaperStyle::from_registry_values(" 10 ", " 0 "),
            Some(WallpaperStyle::Fill)
        );
        assert_eq!(
            WallpaperStyle::from_registry_values("22", "1"),
            Some(WallpaperStyle::Tile)
        );
        assert_eq!(WallpaperStyle::from_registry_values("22", "0"), None);
    }

    #[test]
    fn parse_windows_rgb_handles_valid_and_invalid_inputs() {
        use super::parse_windows_rgb;

        assert_eq!(parse_windows_rgb("30 58 95"), Some([30, 58, 95]));
        assert_eq!(parse_windows_rgb("  0   255  128 "), Some([0, 255, 128]));
        assert_eq!(parse_windows_rgb("30 58"), None);
        assert_eq!(parse_windows_rgb("30 58 95 1"), None);
        assert_eq!(parse_windows_rgb("30 256 95"), None);
        assert_eq!(parse_windows_rgb("-1 0 0"), None);
        assert_eq!(parse_windows_rgb(""), None);
    }

    #[test]
    fn rgba_subrect_to_bgr24_crops_pads_and_composites_over_white() {
        use super::rgba_subrect_to_bgr24;
        use crate::ops::SourcePixelRect;

        // 3x2 RGBA image; crop right 2x2 subrect -> width 2 => 6 bytes/row padded to 8 bytes.
        let rgba = vec![
            1, 2, 3, 255, 10, 20, 30, 255, 255, 0, 0,
            0, // row 0: [skip, (10,20,30), transparent->white]
            4, 5, 6, 255, 0, 128, 255, 255, 0, 0, 0, 255, // row 1: [skip, (0,128,255), black]
        ];
        let bgr = rgba_subrect_to_bgr24(
            3,
            2,
            &rgba,
            SourcePixelRect {
                x: 1,
                y: 0,
                width: 2,
                height: 2,
            },
        )
        .expect("subrect BGR24");
        assert_eq!(bgr.len(), 16);
        // Bottom-up: row 1 first, then row 0.
        assert_eq!(&bgr[0..8], &[255, 128, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&bgr[8..16], &[30, 20, 10, 255, 255, 255, 0, 0]);
    }

    #[test]
    fn is_safe_external_url_allows_only_safe_http_https_and_mailto() {
        use super::is_safe_external_url;

        assert!(is_safe_external_url("https://example.com"));
        assert!(is_safe_external_url("HTTP://example.org:8080/path?q=1#x"));
        assert!(is_safe_external_url("https://[::1]:8443/test"));
        assert!(is_safe_external_url(
            "mailto:alice@example.com?subject=Hello%20World"
        ));

        for unsafe_url in [
            "",
            "http://",
            "https:///path",
            "https://.evil.com",
            "https://example.com\\path",
            "https://example.com/has space",
            "https://example.com/\n",
            "file:///C:/Windows/System32/cmd.exe",
            "javascript:alert(1)",
            "cmd:/c calc",
            "ms-msdt:id",
            "C:\\Windows\\notepad.exe",
            "mailto:",
            "mailto:not-an-email",
            "mailto:a@b.com/../../evil",
        ] {
            assert!(
                !is_safe_external_url(unsafe_url),
                "{unsafe_url:?} should be rejected"
            );
        }
    }
}
