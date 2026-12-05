# Quicklime — Missing Features & Priority Backlog

The old phase numbers have been retired. Below is the complete flat backlog of remaining features, codec/rendering upgrades, and open issues grouped by area so each item can be assigned an independent priority (`P0` / `P1` / `P2` / `Drop`).

---

## 1. Filters & Color Adjustments (GPU)

| Feature | Description | Priority |
|---|---|---|
| Monochrome / Grayscale | Real-time GPU monochrome/grayscale toggle baked on save | TBD |
| Quick Preset Filters | Negative (Invert), Sepia, Auto-Contrast / Auto-Levels | TBD |
| Blur, Sharpen & Edge Filters | Gaussian Blur, Sharpen / Unsharp Mask, Edge Detect / Emboss | TBD |
| Color & Tone Sliders | Real-time Brightness, Contrast, Gamma, Saturation, Hue, RGB channel balance, and Levels | TBD |

---

## 2. Editing & Export

| Feature | Description | Priority |
|---|---|---|
| Lossless JPEG Transforms | Pure-Rust DCT MCU-block Rotate (90°/180°/270°), Flip (H/V), and MCU-aligned Lossless Crop to File without re-encoding generation loss | TBD |
| Save / Save As Quality & Size Preview | Quality/compression sliders with live estimated output byte size before saving | TBD |
| Additional Save Formats | Export support for AVIF, JXL, and static GIF | TBD |
| Arbitrary-Angle Rotation | Free straightening / custom angle rotation | TBD |
| Fixed Pixel-Size Crop Presets | Fixed `W × H` crop dimension presets alongside existing aspect-ratio presets | TBD |
| Crop & Resize Full Animations | Apply Crop and Resize across every frame of GIF, APNG, and animated WebP (currently Rotate/Flip stays animated while Crop/Resize freezes to the current frame) | TBD |
| Draw Board Annotations | Non-destructive vector/raster overlay tools for text callouts, arrows, rectangles/ellipses, highlighter, blur/pixelate censor boxes, and stamps | TBD |

---

## 3. Viewing, Zoom & Inspection

| Feature | Description | Priority |
|---|---|---|
| Magnifier Glass | Click-and-hold magnifying lens when image fits the viewport (configurable zoom factor, lens size, circle/square shape) | TBD |
| Navigator Minimap | Live viewport rectangle inside the side drawer for rapid panning on zoomed images | TBD |
| RGB + Luminance Histogram | Live channel histogram in the Info panel alongside existing EXIF, ICC, and file metadata | TBD |
| Animation Scrubber & Speed Control | Timeline scrubber bar and playback speed multiplier for animations | TBD |
| Extra Zoom Modes | Lock zoom level across images, Fit Width, and Fit Height | TBD |
| Fullscreen Chrome Peek | Temporarily reveal top/bottom bars while remaining in fullscreen | TBD |
| Slideshow | Timed slideshow with configurable interval, shuffle/loop, GPU shader transitions, and optional background audio | TBD |

---

## 4. Formats, Color & Rendering

| Feature | Description | Priority |
|---|---|---|
| ICC Color Management | Convert embedded ICC profiles (Display P3, Adobe RGB, ProPhoto, etc.) to monitor color space via `moxcms` (profiles are currently parsed and displayed only) | TBD |
| Built-in Pure-Rust AVIF Support | Self-contained AVIF decode (`rav1d`) and encode (`ravif`) without relying on the Windows AV1 Video Extension via WIC | TBD |
| Zoom-Aware SVG Re-Rasterization | Dynamically re-rasterize vector SVGs at high zoom instead of upscaling the initial ≤4096 px bitmap | TBD |
| GPU Texture Tiling for Huge Images | Render images larger than 16,384 px using GPU texture tiles instead of CPU-downscaling to the device texture limit | TBD |

---

## 5. Windows Integration & Workflow

| Feature | Description | Priority |
|---|---|---|
| External Editor Launcher | Launch configured external editor(s) via `E` (automatic reload on external save already works) | TBD |
| Copy File / Path Shortcuts | Global `Ctrl+Shift+C` shortcut to copy active file path or file object (`CF_HDROP`) to clipboard | TBD |
| Set as Desktop Wallpaper | Apply active image as Windows wallpaper (Fill, Fit, Stretch, Tile, Center) | TBD |
| Print Dialog | Windows print workflow with layout, scaling, and page setup | TBD |
| Touch & Precision Trackpad Gestures | Pinch-to-zoom and horizontal swipe navigation on touchscreens and precision touchpads | TBD |
| Preferences & Keybinding Editor UI | Graphical settings dialog, custom keybindings, and optional single-instance window toggle | TBD |

---

## 6. Polish & Known Issues

| Feature | Description | Priority |
|---|---|---|
| Browser Drag-and-Drop `%TEMP%` Fix | Snapshot drops originating from `%TEMP%` into `MemorySource` so images dropped from browsers do not vanish after ~1 second (see [known-issues.md](known-issues.md)) | TBD |
| Final App & File-Type Icons | Replace placeholder half-lime app icon and generic per-format `.ico` resources with final artwork | TBD |
