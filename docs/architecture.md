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
+-----------------------------------------------------------------------+
| [Top Toolbar: Open | Prev/Next | Zoom/Fit | Rotate | Filter | Drawer] |
+----------------------------------------------------+------------------+
|                                                    | Right Drawer     |
|                                                    | (Collapsible)    |
|               wgpu Image Viewport                  | - Navigator      |
|         (100% unobstructed image area)             | - EXIF / Info    |
|                                                    | - Histogram      |
|                                                    | - Filters        |
|                                                    | - Archive Tree   |
+----------------------------------------------------+------------------+
| filename.jxl (12/143) | 3840x2160 | 1.4 MB | 64% | [Play 12/48 fps]   |
+-----------------------------------------------------------------------+
```

- **Windowing & Rendering Split:** `winit` owns the event loop (`ControlFlow::Wait` when idle) and `wgpu` owns the swapchain. `egui` (via `egui-wgpu`) lays out the top toolbar, bottom status bar, and optional right drawer, yielding an exact unobstructed `central_rect`.
- **Custom Image Viewport Pass:** A dedicated `wgpu` render pass draws strictly inside `central_rect`, handling Lanczos/bicubic downscaling, crisp nearest-neighbor pixel zoom, checkerboard transparency, real-time filter shaders, magnifier glass rendering, GPU slideshow transitions, and tiled textures for oversized images (`> 8192px` per side).

---

## 3. Module Architecture

- **`source`**: Virtual `ImageSource` trait unifying `FolderSource`, `ZipSource`, `SevenZSource`, and `RarSource`, with natural sorting, entry metadata, and session password handling.
- **`codec`**: Format detection, static and animated decoding (with accurate per-frame disposal/timing), encoding for Save As, EXIF/XMP parsing, ICC profile extraction, and Windows WIC fallback.
- **`cache`**: Bounded-memory LRU cache of decoded frames and GPU textures, plus a background prefetch pool with generation-token cancellation.
- **`render`**: `wgpu` image viewport pipeline, filter uniforms, resampling shaders, magnifier lens pass, and texture tiling.
- **`ops`**: Non-destructive filter/adjustment parameters, general editing (crop, resize, rotate/flip), lossless JPEG MCU transforms, and dual Undo/Redo stacks (File Undo vs. Edit Undo).
- **`ui`**: `egui` toolbar, status/animation bar, collapsible right drawer, modal dialogs (password prompt, Save As, rename, favorite-folder move/copy, preferences).
- **`platform`**: Trait abstraction with Windows implementation (`windows` crate) for Recycle Bin delete + Shell restore, desktop wallpaper, printing, clipboard, file watching (external editor reload), and WIC codecs.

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
| Archives & Comics | `.zip`/`.cbz`, `.7z`/`.cb7`, `.rar`/`.cbr` | `zip`, `sevenz-rust2`, `unrar` |

---

## 5. Phased Implementation Plan

1. **Phase 0 — Window & GPU Shell:** `winit` + `wgpu` + `egui` non-occluding layout, reactive ~0% idle loop, custom dark theme, file open & drag-and-drop.
2. **Phase 1 — Core Viewer, Modern Formats & Animation:** `ImageSource` (`FolderSource`), async prefetch cache, JXL / animated WebP / APNG / GIF / core formats / SVG / WIC fallback, MaxView input bindings, GPU resampling shader, animation playback bar.
3. **Phase 2 — First-Class Archives & Comics:** `ZipSource`, `SevenZSource`, `RarSource`, password prompt & session cache, archive entry drawer, archive prefetching.
4. **Phase 3 — Undoable Delete, Inspection & File Workflow:** Immediate Recycle Bin delete + Shell `Ctrl+Z` restore & re-select, Magnifier glass, Navigator minimap, EXIF + Histogram drawer, Clipboard, Rename (`F2`), Favorite-folder Move/Copy, External Editor (`E`) + auto-reload.
5. **Phase 4 — GPU Filters, Quick Editing & Lossless JPEG:** Real-time GPU filters (Negative, Monochrome, Sepia, Blur, Sharpen, Brightness/Contrast/Gamma/Saturation/Levels), Crop, Resize, Lossless JPEG rotate/flip/crop, Save As modern formats, Edit Undo/Redo.
6. **Phase 5 — Windows Extras & Extended Parity:** Wallpaper, Printing, Color Management (`moxcms`), Slideshow (GPU transitions + audio), Draw Board annotations, Touch/Trackpad gestures, Preferences & Keybinding editor.

---

## 6. Behavioral Decisions

- **Archives in normal folders:** Folder scrolling visits standalone images only. Archives (`.zip`/`.cbz`, `.7z`/`.cb7`, `.rar`/`.cbr`) are opened explicitly via Explorer double-click, File Open, drag-and-drop, or the archive list.
- **`Delete` inside an archive:** Single-entry deletion inside archives is disabled and reports a non-intrusive toast (preventing slow/risky repacking). Deleting the archive file itself is only available through an explicit action.
- **Window sizing:** Fixed / remembered window size only — no automatic window resizing when stepping through images. Images scale to fit inside the viewport.
- **Multiple images from Explorer:** Opening another image spawns a new window by default (making side-by-side comparison easy), with an optional single-instance mode planned later.
