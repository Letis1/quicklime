# Quicklime — Architecture & Design Decisions

## 1. Design Goals

1. **Non-Occluding Visible Chrome:** Toolbars, status bar, and collapsible inspector panels reserve dedicated layout space outside the image viewport so UI never covers image pixels. Fullscreen mode hides all chrome cleanly.
2. **Archive-First Engine:** `.zip`/`.cbz`, `.7z`/`.cb7`, and `.rar`/`.cbr` (including password-protected archives) are handled through the same virtual source abstraction as filesystem directories.
3. **High Perceived Speed:** Sub-second cold start (DX12-first GPU init, DWM window cloaking, async fallback fonts, parallel startup fast-path decode), asynchronous decoding, directional prefetching (`+1, +2, -1`) with cancellation during rapid scrolling, GPU-accelerated rendering, and near-zero idle CPU usage.
4. **MaxView Ergonomics by Default:** Default inputs follow FastStone MaxView muscle memory (mouse wheel = next/prev, `Ctrl+Wheel` = zoom, left-click drag-to-pan, immediate Recycle Bin `Delete` with `Ctrl+Z` restore, draw-first Crop Mode, keyboard-layout-aware shortcuts for `QWERTZ`/`AZERTY`).
5. **Windows-First, Portable Core:** Platform-agnostic core modules paired with a thin `platform` layer for Windows integrations (Recycle Bin delete + Shell restore, Clipboard, OLE Drag-Out, WIC codecs, Explorer sort sync, file watching, per-user Explorer file associations).

---

## 2. UI Layout & Viewport Split

```text
+---------------------------------------------------------------------------------------------------+
| [Files] [Open] [Edit ▾] [Save*]    <  [ ⋮⋮ photo_02.png · 2 / 12 ]  >     [QR] [Info] [⛶] [⋯]    |
+----------------------+-----------------------------------------------------------+----------------+
| Vol_01.cbz   ZIP · 4 |                                                           | Info         × |
| [Search...         ] |                                                           | ────────────── |
| [Name|Date|Size|Type↑]|                   wgpu Image Viewport                    | 002.png        |
| ▸ ch1            (2) |             (100% unobstructed image area)                | PNG · ZIP      |
|   001.png            |                                                           | Location [Copy]|
| ▌ 002.png            |                                                           | ...            |
+----------------------+-----------------------------------------------------------+----------------+
| 320 × 240 · 1.18 MB · PNG                 [|< ▶ >| 3/12]                 [Shrink|Fit|1:1] [- 100% +] [• Smooth] |
+---------------------------------------------------------------------------------------------------+
```

(*`Save` appears conditionally in the top bar next to `Open` when unsaved edits exist; entering Crop & Transform, Censor, or Adjust opens the tool in the left panel slot—temporarily replacing `Files` and restoring it on exit—so `Info` stays open on the right.*)

- **Windowing & Rendering Split:** `winit` owns the event loop (`ControlFlow::Wait` / `WaitUntil`) and `wgpu` owns the swapchain. `egui` (via `egui-wgpu`, styled with `resvg`-rasterized crisp vector icons, a layered `#111215` darkroom palette, and native OS UI + CJK fallback fonts) lays out a 3-zone slim top bar (with `Edit ▾` and `⋯` popovers, and a right-side `QR` toggle), a dedicated left slot shared between the collapsible `Files` tree sidebar (`B`) and non-occluding edit panels (`Crop & Transform` (`X`), `Censor` (`C`), and unified `Adjust` (`A` / `Ctrl+L` / `Ctrl+Shift+F`, combining Levels, Tone, Color, RGB Channels, and live GPU Blur/Sharpen/Edge/Emboss with Hold-to-Compare)), a dedicated collapsible right slot shared between the `Info` panel (`I`) with EXIF/ICC/chunk metadata and Windows filesystem attributes/timestamps and the on-demand `QR Codes` panel (`Q`) with structured payload cards and 1:1 viewport quadrilateral highlights, a slim bottom status/playback/zoom bar (plus a non-occluding `Video Bar` when viewing videos and an inline large-video gate card offering `Open in Default Player` or `Play Inline Anyway`), plus full viewport right-click context menus and modals (`Save As` (`Ctrl+Shift+S`, format-specific quality/compression controls with live estimated byte size), Windows Print Dialog with live page preview, password prompt, permanent-delete confirmation, rename, resize, unsaved-changes guard, wallpaper preview, Windows integration).
- **Shared `FrameRenderer` & Headless Verification:** `FrameRenderer` composes both the custom viewport pass and `egui` overlay through one shared code path used by both the live window and `#[cfg(test)]` headless offscreen `wgpu` tests, keeping the production binary free of debug flags.
- **Custom Image Viewport Pass:** A dedicated `wgpu` render pass renders strictly inside `central_rect`, handling mipmapped Catmull-Rom downscaling, crisp nearest-neighbor pixel zoom (`>= 2x`), checkerboard transparency, real-time color/tone/RGB/Levels adjustments (`A`), multi-pass GPU spatial filter previews (`filter.wgsl`), GPU Rec. 709 Monochrome preview for animations (`G`), zoom-aware high-resolution SVG vector detail overlays (`VectorDetailLayer`), and apron-padded GPU texture tiling (with overview proxy) for oversized images exceeding the device texture limit (`> 16,384 px`).

---

## 3. Module Architecture

- **`source`**: Virtual `ImageSource` trait unifying `FolderSource`, `ZipSource`, `SevenZSource`, `RarSource`, and in-memory `MemorySource`, providing position-independent `EntryId`, content `EntryRevision`, `SourceCapabilities`, full-width-aware natural sorting, entry metadata, and session password handling.
- **`codec`**:
  - Static and animated decoding (GIF, APNG, animated WebP, JXL via `jxl-oxide`, pure-Rust AVIF via `avif-parse`/`rav1d`/`yuv`, multi-page TIFF, SVG via `resvg` with retained vector trees for zoom-aware re-rasterization in `svg.rs`, PCX, core raster formats via `image`, plus Windows WIC fallback for HEIC/RAW/legacy formats).
  - ICC color management (`color.rs` via `moxcms`) converting embedded ICC v2/v4 profiles (Display P3, Adobe RGB, ProPhoto, etc.) and sRGB sources to the active Windows monitor ICC profile (`GetICMProfileW`), with automatic re-targeting on monitor switches and sRGB normalization on save/export/print/clipboard.
  - Container metadata extraction (`kamadak-exif`, ICC v2/v4 profile descriptions, PNG/JPEG/GIF/WebP/JXL chunks).
  - Static encoding (`encode.rs` for PNG, JPEG, WebP, AVIF via `image`/`ravif`, JPEG XL via `zune-jpegxl`, static GIF, TIFF, BMP, TGA, QOI) with configurable `SaveOptions` (quality, lossless/lossy, compression level) and atomic replacement (`MoveFileExW`).
  - Pure-Rust lossless JPEG DCT MCU engine (`jpeg_lossless.rs`) for sequential and progressive Huffman Rotate/Flip and MCU-aligned crop with EXIF Orientation normalization.
  - Live animated Rotate/Flip, Crop, Resize, and Monochrome encoding (`anim_encode.rs`): lossless indexed-pixel/sub-rect transforms for GIF (`gif 0.14`) with RGBA quantization fallback for resized GIFs, lossless RGBA8 APNG re-encoding (`png 0.18`), and lossless/lossy animated WebP re-encoding via `libwebp-sys2 0.2` (`libwebp`) with configurable quality/effort.
- **`video`**: Inline video playback engine (`src/video/mod.rs`, `src/video/windows_mf.rs`) built on Windows Media Foundation `IMFMediaEngine` in frame-server mode with MTA-safe `IWICBitmap::CopyPixels` BGRA-to-RGBA capture, `HasVideo()` validation before transitioning to `Ready` or starting playback, cancellable archive extraction via `ImageSource::read_bytes_cancellable`, background retiring-player handle teardown before delete/rename, and support for the configurable `[video].auto_play_max_mb` auto-play gate.
- **`cache`**: Bounded-memory LRU cache keyed by `(SourceId, EntryId, EntryRevision)` plus a foreground-prioritized background prefetch pool with generation-token cancellation and monitor color-profile awareness.
- **`render`**: `wgpu` image viewport pipeline, single-mip video frame texture reuse (`ViewportRenderer::update_video_frame`), resampling shaders, multi-pass GPU spatial filter pipeline (`filter.wgsl` for Gaussian Blur, Unsharp Mask, Edge Detect, and Emboss), GPU monochrome preview pass for animations, zoom-aware SVG vector detail overlay, apron-padded GPU texture tiling, camera/zoom/pan math (`ImageScreenMapping` for 1:1 box handle projection), and padded zoom/pan bounds during Crop/Censor Mode.
- **`ops`**:
  - `FileUndoStack` & `DeletedFileRecord` for Recycle Bin undo and post-delete selection.
  - `edit.rs`: pixel crop/resize/rotate/flip, `CensorMode` premultiplied-alpha mosaic pixelation & 3-pass separable blur, undoable Rec. 709 grayscale edit, `ColorAdjustments` (Brightness/Contrast/Gamma/Hue/Saturation/RGB + Levels), crop geometry & aspect presets, `EditSession` bounded undo/redo stack, dihedral ($D_4$) `Orientation` algebra, and `AnimEditSession` / `AnimEditState` for composable non-destructive animation orientation, crop, resize, and monochrome history.
  - `filters.rs`: Quick Preset Filters (Negative/Invert, Sepia, Auto-Contrast, Auto-Levels) and CPU reference implementations of Gaussian Blur, Unsharp Mask, Edge Detect, and Emboss matching the GPU shader passes.
  - `print.rs`: Pure-Rust print page layout engine (paper sizes, orientation, margins, Fit/Fill/Actual/Custom scaling, 9-point alignment, DPI extraction, device-pixel target rect computation).
  - `qr.rs`: pure-Rust on-demand QR detection (`rxing` + `rqrr`) with multi-scale/multi-binarizer/contrast/rotation escalation, structured payload parsing (URLs, Wi-Fi, Email, Phone, SMS, Geo, Contact, 2FA, text, binary), and reading-order deduplication.
- **`settings`**: Versioned, atomically saved `quicklime.toml` persistence (`%APPDATA%\Quicklime\quicklime.toml` with automatic portable mode beside `quicklime.exe`), portable/AppData persistent `wallpaper.png` path resolution, comment/unknown-key preservation via `toml_edit`, and multi-monitor window geometry clamping.
- **`ui`**: `egui` toolbar (with `Edit ▾` and `⋯` popovers), `video_bar` playback controls, inline large-video gate card, left-hand `Files` drawer and unified edit panels (`Crop & Transform`, `Censor` with shared box overlays, and `Adjust` combining interactive Levels/Color sliders with live GPU effects), right-hand `Info` drawer, context menu, status/animations bar, and modal dialogs (`Save As` with live byte-size preview, Print dialog with live page preview, Wallpaper preview, Resize, Rename, Delete, Unsaved, Password, Windows integration).
- **`platform`**: Platform abstraction with Windows implementation (`windows` crate) for lossless PNG + 24-bit `CF_DIB` clipboard copy, `PNG`/`CF_DIBV5`/`CF_DIB`/`CF_HDROP` clipboard paste, copy-only OLE `DoDragDrop` (`IShellItem` + `BHID_DataObject`), immediate Recycle Bin delete (`IFileOperation` + fail-closed progress sink) + Shell `"undelete"` restore (`IContextMenu`), atomic `MoveFileExW` file rename/replace, `open_with_default_app` (`ShellExecuteW`), filesystem attribute/timestamp queries, Explorer active sort synchronization (`IShellWindows`/`IFolderView2`), `ReadDirectoryChangesW` folder watching, desktop wallpaper application (`SystemParametersInfoW`), Windows monitor ICC profile queries (`GetICMProfileW`), GDI printing (`print_windows.rs` via `EnumPrintersW` / `CreateDCW` / `StartDocW` / `StretchDIBits`), precision trackpad pinch subclass hook (`WM_MOUSEWHEEL` + `MK_CONTROL`), WIC codecs, DWM startup cloaking, and per-user Windows Shell file associations.

---

## 4. Format, Codec & Archive Strategy

Built targeting `x86_64-pc-windows-msvc` with pure-Rust crates, self-contained `cc-rs` crates (auto-discovering MSVC), and Windows WIC fallback:

| Category | Formats | Backend |
|---|---|---|
| Core Raster & Animation | PNG, APNG, JPEG, GIF, BMP, TIFF (multi-page), ICO/CUR, TGA, PNM, QOI | `image 0.25`, `png 0.18`, `gif 0.14`, `tiff 0.11` |
| JPEG XL | `.jxl` (static & animated decode, lossless encode) | `jxl-oxide 0.12`, `zune-jpegxl 0.5` |
| AVIF | `.avif`, `.avis` (pure-Rust decode & encode) | `avif-parse 2.1` + `rav1d 1.1` + `yuv 0.8` (decode), `image 0.25` / `ravif` (encode) |
| WebP | `.webp` (static & animated decode/encode) | `image` (decode & static encode), `libwebp-sys2 0.2` (animated encode) |
| Vector & Legacy | `.svg`, `.svgz`, `.pcx` | `resvg 0.51`, `pcx 0.2` |
| HEIC & Legacy Windows | `.heic`, `.heif`, `.wmf`, `.emf`, `.jp2`, RAW (plus AVIF fallback) | Windows WIC (`windows 0.62`) fallback |
| Video (Inline) | `.mp4`, `.m4v`, `.mov`, `.webm`, `.mkv`, `.wmv`, `.avi` | Windows Media Foundation (`IMFMediaEngine`, installed OS codecs) |
| Metadata | EXIF, ICC v2/v4, PNG/JPEG/GIF/WebP/JXL chunks | `kamadak-exif 0.6` + container parsers |
| Archives & Comics | `.zip`/`.cbz`, `.7z`/`.cb7`, `.rar`/`.cbr` | `zip 9` (`aes-crypto`), `sevenz-rust2 0.28` (`aes256`), `unrar 0.5` |

- **Resource & Safety Guards:** Static images enforce a 2 GiB decoded-byte guard (including `f32` working buffers for JXL), and individual disk files / extracted archive entries allow up to 2 GiB. Animations exceeding 128 MiB of decoded RGBA frames stream from compressed memory via a bounded 128 MiB sliding RAM window without truncation, supporting instant local stepping and zero-disk background seek. Images exceeding the GPU's `max_texture_dimension_2d` (requested up to `16384`) upload an overview proxy plus apron-padded GPU texture tiles so zoomed-in viewing preserves full native pixel detail without seams, and solid-block archives spill overflowing entries from a 128 MiB RAM LRU into a bounded 2 GiB temporary disk cache cleaned up on close.

---

## 5. Implemented Capabilities & Backlog

- **Implemented Core:** Windowed & fullscreen `winit`/`wgpu`/`egui` viewer with ~0% idle loop, headless `wgpu` visual test suite, fast DX12 startup with DWM cloaking, async decoded LRU cache & directional prefetching (`+1, +2, -1`), streaming animations, inline video playback via Windows Media Foundation (folders & archives, non-occluding video bar, shortcuts, cancellable archive reads, background handle teardown, and configurable large-file auto-play gate), ZIP/CBZ + 7z/CB7 + RAR/CBR browsing with password support & solid spill cache, `Files` tree sidebar with live search & Windows Explorer sort matching, live `ReadDirectoryChangesW` folder watcher, full `Info` metadata panel, ICC color management (`moxcms` + live Windows monitor profile tracking), zoom-aware async SVG re-rasterization, touch & precision trackpad gestures (pinch-to-zoom, two-finger pan, horizontal swipe navigation), browser `%TEMP%` drag-and-drop snapshotting into `MemorySource`, Clipboard copy/paste & OLE Drag-Out, undoable Recycle Bin delete (`Ctrl+Z`), in-app Rename (`F2`), Reveal in Explorer (`Ctrl+Shift+E`), Set as Desktop Wallpaper (Fill/Fit/Stretch/Tile/Center), Windows Print Dialog (`Ctrl+P`) with live page preview and GDI printing, persistent `quicklime.toml` settings, per-user Windows Shell associations, interactive Crop Mode (draw-first box, aspect presets, crop-to-clipboard/file), Blur/Pixelate Censor Mode (`C`), Color & Contrast Adjustment Mode (`A`, real-time GPU Brightness/Contrast/Gamma/Hue/Saturation/RGB + Levels sliders with CPU bake & Hold-to-Compare), Filters Panel (`F`, Quick Preset Filters: Negative, Sepia, Auto-Contrast, Auto-Levels + live GPU Gaussian Blur, Unsharp Mask, Edge Detect, Emboss), on-demand QR Code Reader (`Q`, pure-Rust background decode with right-side structured Wi-Fi/URL/contact cards, 1:1 viewport quadrilateral overlays, copy, and safe external link launch), undoable Rec. 709 Monochrome edit (`G`), Resize, Rotate/Flip (with selection tracking), pure-Rust lossless JPEG DCT MCU Rotate/Flip/Crop, full-animation GIF/APNG/WebP Rotate/Flip/Crop/Resize & Monochrome with debounced background pre-encoding for instant Drag-Out & Save, non-occluding Save As / Export options panel with quality/compression controls and live estimated byte size, Edit Undo/Redo, pure-Rust AVIF decode + AVIF/JXL/GIF export, GPU texture tiling for oversized images, and atomic `Ctrl+S` / `Save As...`.
- **Remaining Feature Backlog:** Organized flat by area (without phase numbering) in [roadmap.md](roadmap.md) for direct priority assignment.
- **Known Bugs:** Tracked in [known-issues.md](known-issues.md).

---

## 6. Behavioral Decisions

- **Archives in normal folders:** Folder scrolling visits supported standalone images and videos. Archives (`.zip`/`.cbz`, `.7z`/`.cb7`, `.rar`/`.cbr`) are opened explicitly via Explorer double-click, File Open, drag-and-drop, or the archive list.
- **Inline video playback & large-file gate:** Mixed folders and archives enumerate `.mp4`, `.m4v`, `.mov`, `.webm`, `.mkv`, `.wmv`, and `.avi` alongside images, while image editing/printing actions remain disabled on videos. Videos larger than `[video].auto_play_max_mb` (default `500` MB; `0` disables the gate, uniform across formats with no resolution cap) do not auto-play and instead show a non-blocking inline card offering **Open in Default Player** or **Play Inline Anyway**.
- **`Delete` inside an archive:** Single-entry deletion inside archives is disabled and reports a non-intrusive toast (preventing slow/risky repacking). Deleting the archive file itself is only available through an explicit action.
- **Window sizing:** Fixed / remembered window size only — no automatic window resizing when stepping through images. Images scale to fit inside the viewport.
- **Multiple images from Explorer:** Opening another image spawns a new window by default (making side-by-side comparison easy), with an optional single-instance mode planned later.
- **Folder sort order:** Stepping order matches the user's active folder ordering. By default Quicklime queries any open Windows Explorer window for that folder via COM (`IShellWindows` / `IFolderView2`, preferring the foreground window) and supports in-app sort modes (Name, Date Modified, Size, Type, Ascending/Descending) persisted in `quicklime.toml`.
- **Edited animation Drag-Out & playback:** Rotating, flipping, cropping, resizing, or converting an animated GIF, APNG, or WebP to monochrome keeps the animation live in the viewport via composable `AnimEditState` frame transforms (with a bounded LRU frame preview cache) and debounced background re-encoding (~250 ms), so `Alt+Drag` (even while paused), `Ctrl+S`, and the Save As quality/size preview panel reuse the full edited animation rather than stalling the UI.
- **Windows file associations & Explorer integration:** Quicklime registers file associations separately from archives under per-user `HKCU` (no UAC/admin needed). Image extensions register `Quicklime.<ext>` ProgIDs (pointing `DefaultIcon` at embedded generic per-format `.ico` resources for readable Explorer thumbnail corner badges), `OpenWithProgids`, `Applications\quicklime.exe\SupportedTypes`, and `RegisteredApplications` / `Capabilities\FileAssociations` for **Open with** and Windows **Default apps**. Supported video extensions register `Quicklime.<ext>` ProgIDs (using the app icon), `OpenWithProgids`, and `SupportedTypes` so Quicklime appears in **Open with** without advertising itself as a primary video player in Windows **Default apps**. Archive extensions register a non-intrusive `SystemFileAssociations\.<ext>\shell\Quicklime` right-click entry (`"Open with Quicklime"`) so existing archive handlers remain the double-click default. Optional folder context-menu verbs open directories or background clicks in Quicklime. All registrations target `current_exe()`.
- **Versioning scheme (`v<feature>.<fix>`):** `Cargo.toml` omits `package.version` so Git tags are the single source of truth via `build.rs` (`QUICKLIME_VERSION`). GitHub Actions injects the pushed `v*` tag directly into release builds, while local untagged builds fall back to `git describe --tags` or `dev-<commit>` / `dev`.
- **Persistent settings (`quicklime.toml`):** Settings use versioned, atomically written TOML stored at `%APPDATA%\Quicklime\quicklime.toml` by default, with automatic portable mode when a `quicklime.toml` file exists next to `quicklime.exe`. Persisted state covers window geometry (clamped to connected displays), default zoom/smooth preferences, sort order preferences, and panel states/widths; archive passwords remain strictly in-memory per session.
