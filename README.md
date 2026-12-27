# Quicklime

Quicklime is a fast, modern Windows-first image viewer written in Rust, inspired by **FastStone MaxView**. It combines
GPU-accelerated rendering (`wgpu`), direct archive browsing, and quick built-in editing with a clean, non-occluding
interface.

## Features

### Clean, Non-Occluding Interface

- **Unobstructed canvas:** Slim top toolbar, bottom status bar, and collapsible panels sit outside the image area rather
  than covering pixels, with a distraction-free fullscreen mode.
- **Files sidebar:** Collapsible folder and archive tree (including nested folders inside archives) with live search,
  inline sorting (`Name`, `Date Modified`, `Size`, `Type`), and optional automatic Windows Explorer sort matching.
- **Info panel:** Displays dimensions, format, file size, frame count, color/ICC profile info, filesystem timestamps and
  attributes, EXIF metadata, and embedded text/XMP chunks with one-click copy.
- **QR code reader:** On-demand local QR code scanning (`Q`) with structured payload cards (URLs, Wi-Fi, contacts,
  email/phone/SMS/geo/2FA) and 1:1 viewport quadrilateral highlights.

### Fast Browsing & GPU Rendering

- **Responsive navigation:** Fast startup, asynchronous decoding with a bounded LRU cache, directional background
  prefetching, and near-zero idle CPU usage.
- **GPU-accelerated viewport:** Smooth mipmapped downscaling, crisp nearest-neighbor pixel inspection, checkerboard
  transparency background, and automatic GPU texture tiling for oversized images (`> 16,384 px`).
- **Animations & multi-page files:** Streaming playback for large animations without frame truncation, plus play/pause
  and single-frame/page stepping for GIF, APNG, animated WebP, animated JXL, and multi-page TIFF.
- **Inline video playback:** Plays common video files inline from folders and archives via Windows Media Foundation
  with non-occluding playback controls, plus a configurable large-file auto-play gate with one-click handoff to your
  default media player.

### Direct Archive & Comic Viewing

- Open and browse `.zip` / `.cbz`, `.7z` / `.cb7`, and `.rar` / `.cbr` archives directly without extracting, including
  password-protected and solid archives.

### Quick Editing & Export

- **Crop:** Draw-first interactive crop box with aspect-ratio presets, orientation swap, pixel coordinate fields,
  pixel-accurate nudging, and direct Crop to Clipboard or Crop to File.
- **Censor:** Interactive region Blur and Pixelate (mosaic) redaction tool.
- **Adjust & Filters:** Real-time GPU-previewed Levels, Brightness, Contrast, Gamma, Hue, Saturation, RGB balance,
  and spatial effects (Gaussian Blur, Unsharp Mask, Edge Detect, Emboss) with Hold-to-Compare, plus one-click Auto
  Contrast, Auto Levels, Negative, and Sepia presets.
- **Transform & Resize:** 90°/180° rotation, horizontal and vertical flip, Monochrome, and Resize, backed by multi-step
  Undo/Redo.
- **Lossless & animated edits:** Pure-Rust lossless JPEG DCT rotation, flip, and MCU-aligned crop without re-encoding;
  animated GIF, APNG, and WebP rotation, flip, and monochrome across all frames.
- **Safe saving:** Atomic Save and Save As to PNG, JPEG, WebP, AVIF, JPEG XL, GIF, TIFF, BMP, TGA, or QOI.

### Windows Integration & Workflow

- **Instant file management:** Recycle Bin deletion with in-app restore, confirmed permanent delete, in-app Rename, and
  Reveal in Explorer.
- **Clipboard & drag-and-drop:** Copy/paste images, drag files/folders/archives in to open, and drag files (including
  edited images and archive entries) out into other apps.
- **Live folder watching:** Automatically updates the file list and reloads images modified externally.
- **Desktop wallpaper:** Set as Wallpaper dialog with live preview across Fill, Fit, Stretch, Tile, and Center modes.
- **Per-user Shell integration:** Built-in Windows Integration dialog (no administrator rights required) for image file
  associations, archive `"Open with Quicklime"` right-click entries, and folder context-menu entries.
- **Portable or AppData config & Preferences UI:** Graphical Settings dialog (`Ctrl+,`) covering General, Video, and
  searchable live Keybinding Editor with conflict detection, optional single-instance window mode, and automatic
  portable mode when `quicklime.toml` exists beside `quicklime.exe`.

## Supported Formats

| Category          | Formats                                                                                                                                                                                                                                                                                                                                                        |
|-------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **View (Decode)** | JPEG, PNG, APNG, GIF, WebP (static & animated), JPEG XL (`.jxl`, static & animated), AVIF (`.avif`, `.avis`), TIFF (including multi-page), BMP, ICO/CUR, TGA, PCX, PNM (`.ppm`/`.pgm`/`.pbm`/`.pnm`), QOI, SVG/SVGZ, EXR, HDR, DDS, Farbfeld (`.ff`), plus Windows WIC fallback for HEIC/HEIF, JXR, WMF/EMF, and camera RAW (when system codecs are installed) |
| **Save / Export** | PNG, JPEG, WebP (static & animated), AVIF, JPEG XL, GIF (static & animated), APNG (animated transforms), TIFF, BMP, TGA, QOI                                                                                                                                                                                                                                   |
| **Video**         | `.mp4`, `.m4v`, `.mov`, `.webm`, `.mkv`, `.wmv`, `.avi` (inline playback via Windows Media Foundation using installed OS codecs)                                                                                                                                                                                                                               |
| **Archives**      | ZIP / CBZ, 7z / CB7, RAR / CBR (including password-protected archives)                                                                                                                                                                                                                                                                                         |

## Building from Source

Requires Rust (2024 edition) and the MSVC C/C++ build tools on Windows (`x86_64-pc-windows-msvc`).

```powershell
cargo run -- path\to\image_or_archive
cargo build --release
cargo fmt --check
cargo clippy --all-targets
cargo test
```

For architecture notes, remaining backlog items, and known issues,
see [docs/architecture.md](docs/architecture.md), [docs/roadmap.md](docs/roadmap.md),
and [docs/known-issues.md](docs/known-issues.md).

## License & Third-Party Notices

Quicklime is licensed under the [MIT License](LICENSE).

Third-party dependencies are permissively licensed (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `MPL-2.0`,
`Zlib`), with the following notice required for RAR archive support (`unrar_sys` / RARLAB UnRAR):

> UnRAR source code may be used in any software to handle RAR archives without limitations free of charge, but cannot be
> used to develop RAR (WinRAR) compatible archiver and to re-create RAR compression algorithm, which is proprietary.
> Distribution of modified UnRAR source code in separate form or as a part of other software is permitted, provided that
> full text of this paragraph, starting from "UnRAR source code" words, is included in license, or in documentation if
> license is not available, and in source code comments of resulting package.
