# Quicklime

Quicklime is a fast, modern image viewer written in Rust, inspired by **FastStone MaxView**. It pairs MaxView's speed, ergonomics, and direct archive browsing with modern image format support and a clean, visible, non-occluding interface.

> **Status:** Early development.

## Planned Highlights

- **Non-occluding UI:** Slim toolbar, status bar, and collapsible inspector drawer that sit outside the image canvas instead of covering pixels, plus a chrome-free fullscreen mode.
- **First-class archive & comic viewing:** Browse `.zip`/`.cbz`, `.7z`/`.cb7`, and `.rar`/`.cbr` archives directly without extracting, including password-protected archives.
- **Modern & classic formats:** Full support for JXL, animated WebP, APNG, AVIF, HEIC, GIF, PNG, JPEG, TIFF, BMP, ICO, TGA, PCX, QOI, SVG, and more.
- **Speed & ergonomics:** Background prefetching, GPU-accelerated rendering, MaxView-style navigation, click-and-hold magnifier glass, navigator minimap, and instant undoable Delete (Windows Recycle Bin + `Ctrl+Z` restore).
- **Real-time filters & quick editing:** Live GPU filters (negative, monochrome, sepia, blur, sharpen, brightness/contrast/gamma/levels), crop, resize, lossless JPEG rotate/flip/crop, and Save As modern formats.

## Building & Checking

Requires Rust (2024 edition).

```powershell
cargo run
cargo fmt --check
cargo clippy --all-targets
cargo test
```
