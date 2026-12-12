# Quicklime — Missing Features & Priority Backlog

The old phase numbers have been retired. Below is the complete flat backlog of remaining features, codec/rendering upgrades, and open issues grouped by area so each item can be assigned an independent priority (`P0` / `P1` / `P2` / `Drop`).

---

## 1. Filters & Color Adjustments (GPU)

| Feature | Description | Priority |
|---|---|---|
| Quick Preset Filters | Negative (Invert), Sepia, Auto-Contrast / Auto-Levels | P1 |
| Blur, Sharpen & Edge Filters | Gaussian Blur, Sharpen / Unsharp Mask, Edge Detect / Emboss | P1 |
| Levels Adjustment | Input/output black, midtone, and white point Levels control *(Brightness, Contrast, Gamma, Hue, Saturation, and RGB balance completed)* | P1 |
| Global View Filters | Session-scoped display-only GPU filters (e.g., monochrome, invert, tone tweaks) that stay active across all viewed images until toggled off or the app closes — strictly a viewing mode, distinct from per-image undoable edits (never marks images dirty or alters saves/exports) | Maybe |

---

## 2. Editing & Export

| Feature | Description | Priority |
|---|---|---|
| Save / Save As Quality & Size Preview | Quality/compression sliders with live estimated output byte size before saving | P1 |
| Arbitrary-Angle Rotation | Free straightening / custom angle rotation | P2 |
| Fixed Pixel-Size Crop Presets | Fixed `W × H` crop dimension presets alongside existing aspect-ratio presets | P2 |
| Crop & Resize Full Animations | Apply Crop and Resize across every frame of GIF, APNG, and animated WebP (currently Rotate/Flip stays animated while Crop/Resize freezes to the current frame) | P1 |
| Vector / Markup Draw Annotations | Non-destructive vector/raster overlay tools for text callouts, arrows, rectangles/ellipses, highlighter, and stamps *(Blur/Pixelate Censor Tool completed)* | P2 |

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
| Zoom-Aware SVG Re-Rasterization | Dynamically re-rasterize vector SVGs at high zoom instead of upscaling the initial ≤4096 px bitmap | P1 |

---

## 5. Windows Integration & Workflow

| Feature | Description | Priority |
|---|---|---|
| External Editor Launcher | Launch configured external editor(s) via `E` (automatic reload on external save already works) | P2|
| Copy File / Path Shortcuts | Global `Ctrl+Shift+C` shortcut to copy active file path or file object (`CF_HDROP`) to clipboard | P2 |
| Print Dialog | Windows print workflow with layout, scaling, and page setup | P1 |
| Touch & Precision Trackpad Gestures | Pinch-to-zoom and horizontal swipe navigation on touchscreens and precision touchpads | P1 |
| Preferences & Keybinding Editor UI | Graphical settings dialog, custom keybindings, and optional single-instance window toggle | P2 |

---

## 6. Polish & Known Issues

| Feature | Description | Priority |
|---|---|---|
| Browser Drag-and-Drop `%TEMP%` Fix | Snapshot drops originating from `%TEMP%` into `MemorySource` so images dropped from browsers do not vanish after ~1 second (see [known-issues.md](known-issues.md)) | P1 |
| Final App & File-Type Icons | Replace placeholder half-lime app icon and generic per-format `.ico` resources with final artwork | P2 |

---

## 7. Rudimentary Video Playback (Scope Widening)

| Feature | Description | Priority |
|---|---|---|
| Rudimentary Inline Video Playback | Play video files inline when browsing mixed media folders and archives so navigation does not silently skip over videos | TBD |

- **Minimum Scope:**
  - Include video files in folder/archive enumeration (`Files` tree, Next/Prev wheel & keyboard stepping) instead of skipping them.
  - Inline viewport playback (`Space` play/pause, timeline scrubber/seek, mute + volume, auto-play / loop toggle) preserving existing fit/zoom/fullscreen ergonomics.
  - Keep core viewer file workflows working identically on video entries (Recycle Bin delete + `Ctrl+Z` restore, rename, drag-out, Info metadata).
- **Explicit Non-Goals:**
  - **Not** a full-fledged video player (no subtitle engines, chapter menus, multi-track selectors, audio/video DSP equalizers, video editing/transcoding, or network/URL streaming).
  - **Not** a media manager or library organizer.
- **Open Design Questions (to decide later):**
  - **Playback backend on Windows:** Windows Media Foundation (`IMFMediaEngine` / Source Reader + WASAPI) vs. embedded `libmpv` or FFmpeg.
  - **Container / codec baseline:** MP4, WebM, MKV, MOV (H.264, HEVC, VP9, AV1) and reliable software fallback when hardware decoders are absent.
  - **Archive streaming & fast cancellation:** Streaming or temp-spilling archive video entries and tearing down decoders immediately during rapid wheel/keyboard navigation.

---

## 8. Image Analysis (Scope Widening)

| Feature | Description | Priority |
|---|---|---|
| OCR (Text Recognition) | Recognize and copy text from the active image (full image or selected region) on demand | TBD |
| QR Code Reading | Detect and decode QR codes in the active image to inspect, copy, or open decoded payloads (URLs, text, etc.) | TBD |

- **Initial Scope:**
  - On-demand OCR text extraction and QR code decoding from the currently displayed image (including edited/cropped views) without impacting idle or normal browsing performance.
- **Explicit Non-Goals:**
  - **Not** always-on background scanning on every navigation step.
  - **Not** cloud/network OCR APIs (keep image analysis strictly local/offline).
  - **Not** heavy document-layout reconstruction pipelines.
- **Open Design Questions (to decide later):**
  - **OCR backend on Windows:** `Windows.Media.Ocr` via WinRT using installed OS language packs vs. a bundled local engine.
  - **QR / barcode library:** Pure-Rust QR decoder choice (e.g. `rqrr` / `rxing`) and potential future 1D/2D barcode support.
  - **Result presentation:** Overlay highlights vs. modal/panel presentation of detected regions and decoded text.
