# Quicklime — Architecture & Design Decisions

## 1. Design Goals

1. **Non-Occluding Visible Chrome:** Toolbars, status bar, and collapsible inspector drawers reserve dedicated layout space outside the image viewport so UI never covers image pixels. Fullscreen mode hides all chrome cleanly.
2. **Archive-First Engine:** `.zip`/`.cbz`, `.7z`/`.cb7`, and `.rar`/`.cbr` (including password-protected archives) are handled through the same virtual source abstraction as filesystem directories.
3. **High Perceived Speed:** Fast cold start, asynchronous decoding, directional prefetching (`+1, +2, -1`) with cancellation during rapid scrolling, GPU-accelerated rendering, and near-zero idle CPU usage.
4. **MaxView Ergonomics by Default:** Default inputs follow FastStone MaxView muscle memory (mouse wheel = next/prev, `Ctrl+Wheel` = zoom, left-click-hold = magnifier when fitted / drag-pan when zoomed, immediate Recycle Bin `Delete` with `Ctrl+Z` restore), while remaining configurable.
5. **Windows-First, Portable Core:** Platform-agnostic core modules paired with a clean `platform` trait layer for Windows integrations (Recycle Bin delete + Shell restore, Wallpaper, Print, Clipboard, WIC fallback, Explorer integration).

---

## 2. UI Layout & Viewport Split

```text
+---------------------------------------------------------------------------------------------------+
| [Files] [Open]             <  [ ⋮⋮ photo_02.png · 2 / 12 ]  >              [Info] [Fullscreen] [⋯] |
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

- **Windowing & Rendering Split:** `winit` owns the event loop (`ControlFlow::Wait` / `WaitUntil`) and `wgpu` owns the swapchain. `egui` (via `egui-wgpu`, styled with `resvg`-rasterized crisp vector icons, a layered `#111215` darkroom palette, and native OS UI + CJK fallback fonts) lays out a 3-zone slim top bar (`Files`, `Open`, flanking `<`/`>` around a draggable File Pill for OLE drag-out, `Info`, `Fullscreen`, and `⋯` options popover), a dropdown-free bottom bar (technical metadata, contextual animation/page pill, and unified `Shrink | Fit | 1:1`, `- 100% +`, and `Smooth` controls), independently toggleable left `Files` tree sidebar (`B`, owning inline search and dropdown-free sort strip) and right `Info` panel (`I`, with copyable path card), plus a full viewport right-click context menu yielding an exact unobstructed `central_rect`.
- **Shared `FrameRenderer` & Headless Verification:** `FrameRenderer` composes both the custom viewport pass and `egui` overlay through one shared code path used by both the live window and `#[cfg(test)]` headless offscreen `wgpu` tests, keeping the production binary free of screenshot/debug CLI flags.
- **Custom Image Viewport Pass:** A dedicated `wgpu` render pass draws strictly inside `central_rect`, handling Catmull-Rom downscaling, crisp nearest-neighbor pixel zoom (`>= 2x`), checkerboard transparency, real-time filter shaders, magnifier glass rendering, GPU slideshow transitions, and texture limit clamping / tiling for oversized images.

---

## 3. Module Architecture

- **`source`**: Virtual `ImageSource` trait unifying `FolderSource`, `ZipSource`, `SevenZSource`, `RarSource`, and in-memory `MemorySource`, providing position-independent `EntryId`, content `EntryRevision`, `SourceCapabilities`, natural sorting, entry metadata, and session password handling.
- **`codec`**: Format detection, static and animated decoding (with accurate per-frame disposal/timing), encoding for Save As, EXIF/XMP parsing, ICC profile extraction, and Windows WIC fallback.
- **`cache`**: Bounded-memory LRU cache keyed by `(SourceId, EntryId, EntryRevision)` plus a foreground-prioritized background prefetch pool with generation-token cancellation.
- **`render`**: `wgpu` image viewport pipeline, filter uniforms, resampling shaders, magnifier lens pass, and texture tiling.
- **`ops`**: File undo stack (`FileUndoStack`, `DeletedFileRecord`) and post-deletion selection helpers, with planned non-destructive filter/adjustment parameters, general editing (crop, resize, rotate/flip), lossless JPEG MCU transforms, and Edit Undo/Redo.
- **`settings`**: Versioned, atomically saved `quicklime.toml` persistence (`%APPDATA%\Quicklime\quicklime.toml` with automatic portable mode beside `quicklime.exe`), comment/unknown-key preservation via `toml_edit`, and multi-monitor window geometry clamping.
- **`ui`**: `egui` toolbar, status/animation bar, collapsible right drawer, modal dialogs (password prompt, permanent-delete confirmation, Save As, rename, preferences).
- **`platform`**: Platform abstraction with Windows implementation (`windows` crate) for lossless PNG + 24-bit `CF_DIB` clipboard copy, `PNG`/`CF_DIBV5`/`CF_DIB`/`CF_HDROP` clipboard paste, copy-only OLE `DoDragDrop` (`IShellItem` + `BHID_DataObject`), immediate Recycle Bin delete (`IFileOperation` + `IFileOperationProgressSink` fail-closed recycle guard) + Shell `"undelete"` restore (`IContextMenu`), WIC codecs, and planned wallpaper, printing, and file watching.

---

## 4. Format, Codec & Archive Strategy

Built targeting `x86_64-pc-windows-msvc` with a pragmatic mix of pure-Rust crates, self-contained `cc-rs` crates (auto-discovering MSVC), and Windows WIC fallback:

| Category | Formats | Planned Backend |
|---|---|---|
| Core Raster & Animation | PNG, APNG, JPEG, GIF, BMP, TIFF (multi-page), ICO/CUR, TGA, PPM, QOI | `image`, `png`, `zune-jpeg`, `tiff` |
| JPEG XL | `.jxl` (static & animated) | `jxl-oxide` (decode); optional `libjxl` feature (encode) |
| WebP | `.webp` (static & animated) | `image-webp` / `libwebp-sys` |
| AVIF | `.avif` | `rav1d` / `avif-decode`, `ravif` |
| HEIC & Legacy Windows | `.heic`, `.heif`, `.wmf`, `.emf`, `.jp2`, RAW | Windows WIC (`windows` crate) + optional native/Rust backends |
| Vector & Legacy | `.svg`, `.svgz`, `.pcx` | `resvg`/`usvg`, `pcx` |
| Lossless JPEG | `.jpg` rotate/flip/crop | Pure-Rust DCT MCU transform (optional `turbojpeg` feature) |
| Metadata & Color | EXIF, XMP, ICC | `kamadak-exif` / `little_exif`, `moxcms` |
| Archives & Comics | `.zip`/`.cbz`, `.7z`/`.cb7`, `.rar`/`.cbr` | `zip 9` (`aes-crypto`), `sevenz-rust2 0.26` (`aes256`), `unrar 0.5` |

- **Resource & Safety Guards:** Static images enforce a 2 GiB decoded-byte guard (including `f32` working buffers for JXL), and individual disk files / extracted archive entries allow up to 2 GiB so large images and long animations open cleanly. Animations exceeding 128 MiB of decoded RGBA frames automatically stream from compressed memory via a bounded 128 MiB sliding RAM window without frame truncation, providing instant local forward/backward stepping and zero-disk background seek for deep backward jumps. Static images exceeding the GPU's `max_texture_dimension_2d` (requested up to `16384`) downscale on CPU with a streaming premultiplied-alpha box downscaler, and solid-block archives spill overflowing entries from a 128 MiB RAM LRU into a bounded 2 GiB temporary disk cache cleaned up on close.

---

## 5. Phased Implementation Plan

1. **Phase 0 — Window & GPU Shell *(Implemented)*:** `winit` + `wgpu` + `egui` non-occluding layout, reactive ~0% idle loop, native OS fonts, dark theme, file open & drag-and-drop, headless offscreen `wgpu` visual test harness.
2. **Phase 1 — Core Viewer, Modern Formats & Animation *(Implemented)*:** `ImageSource` (`FolderSource`), async prefetch cache, JXL / animated WebP / APNG / GIF / core formats / SVG (`resvg 0.50`) / PCX / WIC fallback, MaxView input bindings, Catmull-Rom & nearest-neighbor GPU resampling, animation playback bar.
3. **Phase 2 — First-Class Archives & Comics *(Implemented)*:** `ZipSource` (`zip 9` with contiguous Central Directory scanning + `chardetng`/`encoding_rs` legacy filename decoding), `SevenZSource` (`sevenz-rust2 0.26`), `RarSource` (`unrar 0.5` with persistent streaming solid-archive worker), full-width digit `natural_sort`, two-tier 128 MiB RAM + 2 GiB temp-disk spill cache (`SolidSpillStore`), non-blocking background archive/folder opening, CJK fallback UI fonts, virtualized collapsible `Files` drawer tree, and encrypted archive password modal.
4. **Phase 3 — Clipboard, Drag-Out, Undoable Delete & Workflow:**
   - **3A *(Implemented)*:** Filter-ready `export_active_rgba` copy (`Ctrl+C` + toolbar Copy icon) writing dual lossless `"PNG"` + 24-bit `CF_DIB` (alpha-over-white) to the Windows clipboard; `Ctrl+V` paste supporting clipboard images via `MemorySource` and `CF_HDROP` file paths; copy-only native OLE `DoDragDrop` (`IShellItem::BindToHandler(BHID_DataObject)`, `DROPEFFECT_COPY`) via `Alt+Drag` or the toolbar Drag-Out icon, with staged temp-dir cleanup on exit.
   - **3B *(Implemented)*:** Immediate Recycle Bin delete (`Delete` + Trash toolbar icon) via `IFileOperation` with `IFileOperationProgressSink` (`TSF_DELETE_RECYCLE_IF_POSSIBLE`) fail-closed guard, `Shift+Delete` / non-recyclable fallback confirmation modal, per-folder LIFO `Ctrl+Z` + Undo toolbar icon restoring the exact recycled item via Shell `IContextMenu` `"undelete"` and re-selecting it in `FolderSource` in natural sort order while preserving `SourceId` cache entries.
   - **3C *(Implemented)*:** Persistent settings (`quicklime.toml`) — atomic versioned TOML in `%APPDATA%\Quicklime\quicklime.toml` with automatic portable mode when `quicklime.toml` exists next to `quicklime.exe`; remembers clamped window geometry/maximized state, default zoom mode, smooth scaling, and Files/Info panel visibility and widths.
   - **3D *(Implemented)*:** Folder sort modes (Name, Date Modified, Size, Type, Ascending/Descending) persisted in `quicklime.toml`, matching the foreground/matching Windows Explorer window's active sort column/direction via COM (`IShellWindows` / `IFolderView2`), and live folder watching (`ReadDirectoryChangesW` with `CancelIoEx`) for background auto-rescan and seamless reload of edited, added, or externally deleted files.
   - **3E *(Implemented)*:** In-app Rename (`F2`) using collision-free `MoveFileExW`, Reveal in Explorer (`Ctrl+Shift+E`), Windows GUI subsystem without a console window, native fatal error dialogs, embedded placeholder application icon + Windows `VERSIONINFO` + generic per-format file-type `.ico` resources (artwork to be replaced with final designs), and separated per-user Windows Shell integration (`HKCU\Software\Classes` + `RegisteredApplications` for images; WinRAR-safe `SystemFileAssociations` context-menu verbs for archives; folder context-menu verbs).
5. **Phase 4 — Quick Editing, Lossless JPEG & Monochrome/GPU Filters *(Planned)*:** Rotate/Flip (including lossless JPEG DCT MCU transforms), Crop (non-occluding viewport overlay + dedicated bottom crop bar with dimmed outer mask, 8-handle box, live `(x, y)` / `W × H` spinboxes, preset aspect ratios/sizes + orientation swap, and direct **Crop**, **Crop to Clipboard**, and **Lossless Crop to File** actions), Resize, Save/Save As modern formats, Edit Undo/Redo, and GPU filters starting with Monochrome (followed by Negative, Sepia, Blur, Sharpen, Brightness/Contrast/Gamma/Saturation/Levels).
6. **Phase 5 — Viewing Extras & Extended Parity *(Planned)*:** Magnifier glass, Navigator minimap, EXIF + Histogram drawer, External Editor (`E`), Color Management (`moxcms`), Slideshow (GPU transitions + audio), Wallpaper, Printing, Draw Board annotations, Touch/Trackpad gestures, Preferences & Keybinding editor.

---

## 6. Behavioral Decisions

- **Archives in normal folders:** Folder scrolling visits standalone images only. Archives (`.zip`/`.cbz`, `.7z`/`.cb7`, `.rar`/`.cbr`) are opened explicitly via Explorer double-click, File Open, drag-and-drop, or the archive list.
- **`Delete` inside an archive:** Single-entry deletion inside archives is disabled and reports a non-intrusive toast (preventing slow/risky repacking). Deleting the archive file itself is only available through an explicit action.
- **Window sizing:** Fixed / remembered window size only — no automatic window resizing when stepping through images. Images scale to fit inside the viewport.
- **Multiple images from Explorer:** Opening another image spawns a new window by default (making side-by-side comparison easy), with an optional single-instance mode planned later.
- **Folder sort order:** Stepping order matches the user's active folder ordering. By default Quicklime queries any open Windows Explorer window for that folder via COM (`IShellWindows` / `IFolderView2`, preferring the foreground window) and supports in-app sort modes (Name, Date Modified, Size, Type, Ascending/Descending) persisted in `quicklime.toml`.
- **Windows file associations & Explorer integration:** Quicklime registers image formats separately from archives under per-user `HKCU` (no UAC/admin needed). Image extensions register `Quicklime.<ext>` ProgIDs (pointing `DefaultIcon` at embedded generic per-format `.ico` resources for readable Explorer thumbnail corner badges), `OpenWithProgids`, and `RegisteredApplications` for **Open with** and Windows **Default apps**. Archive extensions (`.zip`/`.cbz`, `.7z`/`.cb7`, `.rar`/`.cbr`) register a non-intrusive `SystemFileAssociations\.<ext>\shell\Quicklime` right-click entry (`"Open with Quicklime"`) with Quicklime's embedded half-lime app icon so WinRAR or any existing archive handler remains the double-click default. Optional folder context-menu verbs open directories or background clicks in Quicklime. All registrations target `current_exe()`, matching whatever permanent folder standalone `quicklime.exe` lives in.
- **Versioning scheme (`v<feature>.<fix>`):** `Cargo.toml` omits `package.version` so Git tags are the single source of truth via `build.rs` (`QUICKLIME_VERSION`). GitHub Actions injects the pushed `v*` tag directly into release builds, while local untagged builds fall back to `git describe --tags` or `dev-<commit>` / `dev` — allowing `<feature>.<fix>` tags (such as `v1.0`, `v1.1`, `v2.0`) without Cargo's 3-part SemVer constraint.
- **Persistent settings (`quicklime.toml`):** Settings use versioned, atomically written TOML stored at `%APPDATA%\Quicklime\quicklime.toml` by default, with automatic portable mode when a `quicklime.toml` file exists next to `quicklime.exe` (named `quicklime.toml` rather than a generic `config.toml` so it never collides inside shared standalone-tools directories). Persisted state covers window geometry (clamped to connected displays), default zoom/smooth preferences, panel states/widths, and future user preferences; archive passwords remain strictly in-memory per session.
