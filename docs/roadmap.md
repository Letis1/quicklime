# Quicklime — Missing Features & Priority Backlog

The old phase numbers have been retired. Below is the complete flat backlog of remaining features, codec/rendering upgrades, and open issues grouped by area so each item can be assigned an independent priority (`P0` / `P1` / `P2` / `Drop`).

---

## 1. Filters & Color Adjustments (GPU)

| Feature | Description | Priority |
|---|---|---|
| Monochrome / Grayscale | Real-time GPU monochrome/grayscale toggle baked on save | P0 |
| Quick Preset Filters | Negative (Invert), Sepia, Auto-Contrast / Auto-Levels | P1 |
| Blur, Sharpen & Edge Filters | Gaussian Blur, Sharpen / Unsharp Mask, Edge Detect / Emboss | P1 |
| Color & Tone Sliders | Real-time Brightness, Contrast, Gamma, Saturation, Hue, RGB channel balance, and Levels | P1 |

---

## 2. Editing & Export

| Feature | Description | Priority |
|---|---|---|
| Lossless JPEG Transforms | Pure-Rust DCT MCU-block Rotate (90°/180°/270°), Flip (H/V), and MCU-aligned Lossless Crop to File without re-encoding generation loss | P0 |
| Save / Save As Quality & Size Preview | Quality/compression sliders with live estimated output byte size before saving | P1 |
| Additional Save Formats | Export support for AVIF, JXL, and static GIF | P0 |
| Arbitrary-Angle Rotation | Free straightening / custom angle rotation | P2 |
| Fixed Pixel-Size Crop Presets | Fixed `W × H` crop dimension presets alongside existing aspect-ratio presets | P2 |
| Crop & Resize Full Animations | Apply Crop and Resize across every frame of GIF, APNG, and animated WebP (currently Rotate/Flip stays animated while Crop/Resize freezes to the current frame) | P1 |
| Draw Board Annotations | Non-destructive vector/raster overlay tools for text callouts, arrows, rectangles/ellipses, highlighter, blur/pixelate censor boxes, and stamps | A1 |

A1: I only really care about blurring/censoring (P0), everything else is P2

---

## 3. Viewing, Zoom & Inspection

| Feature | Description | Priority |
|---|---|---|
| Magnifier Glass | Click-and-hold magnifying lens when image fits the viewport (configurable zoom factor, lens size, circle/square shape) | P2 |
| Navigator Minimap | Live viewport rectangle inside the side drawer for rapid panning on zoomed images | P2 |
| RGB + Luminance Histogram | Live channel histogram in the Info panel alongside existing EXIF, ICC, and file metadata | P2 |
| Animation Scrubber & Speed Control | Timeline scrubber bar and playback speed multiplier for animations | P2 |
| Extra Zoom Modes | Lock zoom level across images, Fit Width, and Fit Height | P2 |
| Fullscreen Chrome Peek | Temporarily reveal top/bottom bars while remaining in fullscreen | P2 |
| Slideshow | Timed slideshow with configurable interval, shuffle/loop, GPU shader transitions, and optional background audio | P2 |

---

## 4. Formats, Color & Rendering

| Feature | Description | Priority |
|---|---|---|
| ICC Color Management | Convert embedded ICC profiles (Display P3, Adobe RGB, ProPhoto, etc.) to monitor color space via `moxcms` (profiles are currently parsed and displayed only) | P1 |
| Built-in Pure-Rust AVIF Support | Self-contained AVIF decode (`rav1d`) and encode (`ravif`) without relying on the Windows AV1 Video Extension via WIC | P0 |
| Zoom-Aware SVG Re-Rasterization | Dynamically re-rasterize vector SVGs at high zoom instead of upscaling the initial ≤4096 px bitmap | P1 |
| GPU Texture Tiling for Huge Images | Render images larger than 16,384 px using GPU texture tiles instead of CPU-downscaling to the device texture limit | P0 |

---

## 5. Windows Integration & Workflow

| Feature | Description | Priority |
|---|---|---|
| External Editor Launcher | Launch configured external editor(s) via `E` (automatic reload on external save already works) | P2|
| Copy File / Path Shortcuts | Global `Ctrl+Shift+C` shortcut to copy active file path or file object (`CF_HDROP`) to clipboard | P2 |
| Set as Desktop Wallpaper | Apply active image as Windows wallpaper (Fill, Fit, Stretch, Tile, Center) | P0 |
| Print Dialog | Windows print workflow with layout, scaling, and page setup | P1 |
| Touch & Precision Trackpad Gestures | Pinch-to-zoom and horizontal swipe navigation on touchscreens and precision touchpads | P1 |
| Preferences & Keybinding Editor UI | Graphical settings dialog, custom keybindings, and optional single-instance window toggle | P2 |

---

## 6. Polish & Known Issues

| Feature | Description | Priority |
|---|---|---|
| Browser Drag-and-Drop `%TEMP%` Fix | Snapshot drops originating from `%TEMP%` into `MemorySource` so images dropped from browsers do not vanish after ~1 second (see [known-issues.md](known-issues.md)) | P1 |
| Final App & File-Type Icons | Replace placeholder half-lime app icon and generic per-format `.ico` resources with final artwork | P2 |
