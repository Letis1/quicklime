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

## License & Third-Party Notices

Quicklime is licensed under the [MIT License](LICENSE).

Third-party dependencies are permissively licensed (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `MPL-2.0`, `Zlib`), with the following notice required for RAR archive support (`unrar_sys` / RARLAB UnRAR):

> UnRAR source code may be used in any software to handle RAR archives without limitations free of charge, but cannot be used to develop RAR (WinRAR) compatible archiver and to re-create RAR compression algorithm, which is proprietary. Distribution of modified UnRAR source code in separate form or as a part of other software is permitted, provided that full text of this paragraph, starting from "UnRAR source code" words, is included in license, or in documentation if license is not available, and in source code comments of resulting package.
