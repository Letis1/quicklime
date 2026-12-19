/// Millimeters per inch (exact international definition).
pub const MM_PER_INCH: f64 = 25.4;

/// Default image pixel density used for Actual Size printing when no DPI is specified.
pub const DEFAULT_SOURCE_DPI: f32 = 96.0;

/// Minimum allowed custom scale percentage.
pub const MIN_CUSTOM_SCALE_PCT: f32 = 5.0;

/// Maximum allowed custom scale percentage.
pub const MAX_CUSTOM_SCALE_PCT: f32 = 400.0;

/// Maximum number of copies allowed in a single print job.
pub const MAX_PRINT_COPIES: u16 = 99;

/// Maximum per-edge margin in millimeters.
pub const MAX_MARGIN_MM: f32 = 100.0;

/// Standard paper sheet sizes supported by the print dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaperSize {
    Letter,
    A4,
    A3,
    A5,
    Legal,
    Tabloid,
    Photo4x6,
    Photo5x7,
    Photo8x10,
}

impl PaperSize {
    pub const ALL: [Self; 9] = [
        Self::Letter,
        Self::A4,
        Self::A3,
        Self::A5,
        Self::Legal,
        Self::Tabloid,
        Self::Photo4x6,
        Self::Photo5x7,
        Self::Photo8x10,
    ];

    /// Descriptive label displayed in the paper size selector.
    pub fn label(self) -> &'static str {
        match self {
            Self::Letter => "Letter (8.5 × 11 in)",
            Self::A4 => "A4 (210 × 297 mm)",
            Self::A3 => "A3 (297 × 420 mm)",
            Self::A5 => "A5 (148 × 210 mm)",
            Self::Legal => "Legal (8.5 × 14 in)",
            Self::Tabloid => "Tabloid (11 × 17 in)",
            Self::Photo4x6 => "Photo 4 × 6 in",
            Self::Photo5x7 => "Photo 5 × 7 in",
            Self::Photo8x10 => "Photo 8 × 10 in",
        }
    }

    /// Concise label shown in summary readouts.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Letter => "Letter",
            Self::A4 => "A4",
            Self::A3 => "A3",
            Self::A5 => "A5",
            Self::Legal => "Legal",
            Self::Tabloid => "Tabloid",
            Self::Photo4x6 => "4 × 6 in",
            Self::Photo5x7 => "5 × 7 in",
            Self::Photo8x10 => "8 × 10 in",
        }
    }

    /// Portrait `(width_mm, height_mm)` physical dimensions of the sheet.
    pub fn portrait_mm(self) -> (f64, f64) {
        match self {
            Self::Letter => (215.9, 279.4),
            Self::A4 => (210.0, 297.0),
            Self::A3 => (297.0, 420.0),
            Self::A5 => (148.0, 210.0),
            Self::Legal => (215.9, 355.6),
            Self::Tabloid => (279.4, 431.8),
            Self::Photo4x6 => (101.6, 152.4),
            Self::Photo5x7 => (127.0, 177.8),
            Self::Photo8x10 => (203.2, 254.0),
        }
    }

    /// Physical `(width_mm, height_mm)` dimensions oriented for `orientation`.
    pub fn size_mm(self, orientation: PrintOrientation) -> (f64, f64) {
        let (w, h) = self.portrait_mm();
        match orientation {
            PrintOrientation::Portrait => (w, h),
            PrintOrientation::Landscape => (h, w),
        }
    }

    /// Standard Win32 `DMPAPER_*` identifier when the paper size has a standard code.
    pub fn dmpaper_id(self) -> Option<i16> {
        match self {
            Self::Letter => Some(1),  // DMPAPER_LETTER
            Self::Tabloid => Some(3), // DMPAPER_TABLOID
            Self::Legal => Some(5),   // DMPAPER_LEGAL
            Self::A3 => Some(8),      // DMPAPER_A3
            Self::A4 => Some(9),      // DMPAPER_A4
            Self::A5 => Some(11),     // DMPAPER_A5
            Self::Photo4x6 | Self::Photo5x7 | Self::Photo8x10 => None,
        }
    }

    /// Maps a Win32 `DMPAPER_*` identifier back to a known [`PaperSize`].
    pub fn from_dmpaper_id(id: i16) -> Option<Self> {
        match id {
            1 => Some(Self::Letter),
            3 => Some(Self::Tabloid),
            5 => Some(Self::Legal),
            8 => Some(Self::A3),
            9 => Some(Self::A4),
            11 => Some(Self::A5),
            _ => None,
        }
    }
}

/// Page orientation for printed output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintOrientation {
    Portrait,
    Landscape,
}

impl PrintOrientation {
    pub const ALL: [Self; 2] = [Self::Portrait, Self::Landscape];

    /// Picks Landscape for wide images and Portrait for tall or square images.
    pub fn auto_for_image(width: u32, height: u32) -> Self {
        if width > height {
            Self::Landscape
        } else {
            Self::Portrait
        }
    }

    /// Human-readable label shown in the print modal.
    pub fn label(self) -> &'static str {
        match self {
            Self::Portrait => "Portrait",
            Self::Landscape => "Landscape",
        }
    }
}

/// Image scaling mode on the printed page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintScaleMode {
    Fit,
    Fill,
    ActualSize,
    CustomScale,
}

impl PrintScaleMode {
    pub const ALL: [Self; 4] = [Self::Fit, Self::Fill, Self::ActualSize, Self::CustomScale];

    /// Concise label shown in the scaling mode segmented control.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit",
            Self::Fill => "Fill",
            Self::ActualSize => "Actual",
            Self::CustomScale => "Scale %",
        }
    }
}

/// Horizontal image alignment inside the printable area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HorizontalAlign {
    Left,
    Center,
    Right,
}

/// Vertical image alignment inside the printable area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalAlign {
    Top,
    Center,
    Bottom,
}

/// Two-dimensional image placement alignment inside the printable area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrintAlignment {
    pub horizontal: HorizontalAlign,
    pub vertical: VerticalAlign,
}

impl Default for PrintAlignment {
    fn default() -> Self {
        Self::CENTER
    }
}

impl PrintAlignment {
    pub const CENTER: Self = Self {
        horizontal: HorizontalAlign::Center,
        vertical: VerticalAlign::Center,
    };

    /// Creates an alignment from explicit horizontal and vertical components.
    pub const fn new(horizontal: HorizontalAlign, vertical: VerticalAlign) -> Self {
        Self {
            horizontal,
            vertical,
        }
    }
}

/// Measurement unit for displaying and editing print margins and dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintUnit {
    Millimeters,
    Inches,
}

impl PrintUnit {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Millimeters => " mm",
            Self::Inches => " in",
        }
    }

    pub fn mm_to_display(self, mm: f64) -> f64 {
        match self {
            Self::Millimeters => mm,
            Self::Inches => mm / MM_PER_INCH,
        }
    }

    pub fn display_to_mm(self, value: f64) -> f64 {
        match self {
            Self::Millimeters => value,
            Self::Inches => value * MM_PER_INCH,
        }
    }
}

/// Page margins in millimeters measured from each physical paper edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrintMarginsMm {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Default for PrintMarginsMm {
    fn default() -> Self {
        Self::uniform(12.7)
    }
}

impl PrintMarginsMm {
    /// Creates equal margins on all four sides.
    pub const fn uniform(mm: f32) -> Self {
        Self {
            top: mm,
            right: mm,
            bottom: mm,
            left: mm,
        }
    }

    /// Returns true if all four sides are within 0.05 mm of `mm`.
    pub fn is_approx_uniform(self, mm: f32) -> bool {
        (self.top - mm).abs() < 0.05
            && (self.right - mm).abs() < 0.05
            && (self.bottom - mm).abs() < 0.05
            && (self.left - mm).abs() < 0.05
    }

    /// Clamps each edge to `0..=MAX_MARGIN_MM`.
    pub fn clamped(self) -> Self {
        let clamp_edge = |v: f32| {
            if v.is_finite() {
                v.clamp(0.0, MAX_MARGIN_MM)
            } else {
                0.0
            }
        };
        Self {
            top: clamp_edge(self.top),
            right: clamp_edge(self.right),
            bottom: clamp_edge(self.bottom),
            left: clamp_edge(self.left),
        }
    }
}

/// Complete user-configured print job settings.
#[derive(Debug, Clone, PartialEq)]
pub struct PrintSettings {
    pub printer_name: String,
    pub paper_size: PaperSize,
    pub orientation: PrintOrientation,
    pub margins_mm: PrintMarginsMm,
    pub scale_mode: PrintScaleMode,
    pub custom_scale_pct: f32,
    pub source_dpi: f32,
    pub alignment: PrintAlignment,
    pub copies: u16,
    pub unit: PrintUnit,
}

impl Default for PrintSettings {
    fn default() -> Self {
        Self {
            printer_name: String::new(),
            paper_size: PaperSize::Letter,
            orientation: PrintOrientation::Portrait,
            margins_mm: PrintMarginsMm::default(),
            scale_mode: PrintScaleMode::Fit,
            custom_scale_pct: 100.0,
            source_dpi: DEFAULT_SOURCE_DPI,
            alignment: PrintAlignment::CENTER,
            copies: 1,
            unit: PrintUnit::Millimeters,
        }
    }
}

/// Axis-aligned rectangle in physical paper millimeter coordinates (origin at top-left of sheet).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectMm {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectMm {
    pub fn max_x(self) -> f64 {
        self.x + self.w
    }

    pub fn max_y(self) -> f64 {
        self.y + self.h
    }
}

/// Normalized `[0, 1]` source image sub-rectangle visible after margin clipping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceUvRect {
    pub u0: f64,
    pub v0: f64,
    pub u1: f64,
    pub v1: f64,
}

/// Integer pixel sub-rectangle in source image coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourcePixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Integer device-pixel destination rectangle on a Windows GDI printer DC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DevicePixelRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Printer device metrics queried from a Windows GDI printer DC (`GetDeviceCaps`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrinterDeviceMetrics {
    pub dpi_x: f64,
    pub dpi_y: f64,
    pub physical_width_px: i32,
    pub physical_height_px: i32,
    pub physical_offset_x_px: i32,
    pub physical_offset_y_px: i32,
    pub printable_width_px: i32,
    pub printable_height_px: i32,
}

impl PrinterDeviceMetrics {
    /// Physical paper sheet dimensions in millimeters inferred from device caps.
    pub fn physical_page_mm(&self) -> (f64, f64) {
        let dpi_x = self.dpi_x.max(1.0);
        let dpi_y = self.dpi_y.max(1.0);
        let pw = if self.physical_width_px > 0 {
            self.physical_width_px
        } else {
            self.printable_width_px.max(1)
        };
        let ph = if self.physical_height_px > 0 {
            self.physical_height_px
        } else {
            self.printable_height_px.max(1)
        };
        (
            f64::from(pw) / dpi_x * MM_PER_INCH,
            f64::from(ph) / dpi_y * MM_PER_INCH,
        )
    }
}

/// Resolved print layout shared identically by the live UI preview and Windows GDI printing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrintLayout {
    pub page_size_mm: (f64, f64),
    pub printable_rect_mm: RectMm,
    pub image_rect_mm: RectMm,
    pub visible_rect_mm: RectMm,
    pub src_uv: SourceUvRect,
    pub effective_dpi: f64,
    pub clipped: bool,
}

impl PrintLayout {
    /// Converts `src_uv` into integer source pixel bounds clamped to `image_size`.
    pub fn source_pixel_rect(&self, image_size: (u32, u32)) -> SourcePixelRect {
        let img_w = image_size.0.max(1);
        let img_h = image_size.1.max(1);
        let x0 = (self.src_uv.u0 * f64::from(img_w))
            .floor()
            .clamp(0.0, f64::from(img_w - 1)) as u32;
        let y0 = (self.src_uv.v0 * f64::from(img_h))
            .floor()
            .clamp(0.0, f64::from(img_h - 1)) as u32;
        let x1 = (self.src_uv.u1 * f64::from(img_w))
            .ceil()
            .clamp(f64::from(x0 + 1), f64::from(img_w)) as u32;
        let y1 = (self.src_uv.v1 * f64::from(img_h))
            .ceil()
            .clamp(f64::from(y0 + 1), f64::from(img_h)) as u32;
        SourcePixelRect {
            x: x0,
            y: y0,
            width: x1.saturating_sub(x0).max(1),
            height: y1.saturating_sub(y0).max(1),
        }
    }

    /// Maps `visible_rect_mm` into printer GDI device coordinates (relative to printable origin).
    pub fn device_dest_rect(&self, metrics: &PrinterDeviceMetrics) -> DevicePixelRect {
        mm_rect_to_device_rect(self.visible_rect_mm, metrics)
    }

    /// Maps `printable_rect_mm` into printer GDI device coordinates for clip-rect setup.
    pub fn device_clip_rect(&self, metrics: &PrinterDeviceMetrics) -> DevicePixelRect {
        mm_rect_to_device_rect(self.printable_rect_mm, metrics)
    }
}

fn mm_rect_to_device_rect(rect: RectMm, metrics: &PrinterDeviceMetrics) -> DevicePixelRect {
    let dpi_x = metrics.dpi_x.max(1.0);
    let dpi_y = metrics.dpi_y.max(1.0);
    let x0 = (rect.x / MM_PER_INCH * dpi_x).round() as i32 - metrics.physical_offset_x_px;
    let y0 = (rect.y / MM_PER_INCH * dpi_y).round() as i32 - metrics.physical_offset_y_px;
    let x1 = (rect.max_x() / MM_PER_INCH * dpi_x).round() as i32 - metrics.physical_offset_x_px;
    let y1 = (rect.max_y() / MM_PER_INCH * dpi_y).round() as i32 - metrics.physical_offset_y_px;
    DevicePixelRect {
        x: x0,
        y: y0,
        width: (x1 - x0).max(1),
        height: (y1 - y0).max(1),
    }
}

/// Computes exact page geometry, image placement, clipping, UVs, and effective print DPI.
pub fn compute_print_layout(
    image_size: (u32, u32),
    page_size_mm: (f64, f64),
    margins_mm: PrintMarginsMm,
    scale_mode: PrintScaleMode,
    custom_scale_pct: f32,
    source_dpi: f32,
    alignment: PrintAlignment,
) -> PrintLayout {
    let iw = f64::from(image_size.0.max(1));
    let ih = f64::from(image_size.1.max(1));
    let page_w = if page_size_mm.0.is_finite() {
        page_size_mm.0.max(1.0)
    } else {
        210.0
    };
    let page_h = if page_size_mm.1.is_finite() {
        page_size_mm.1.max(1.0)
    } else {
        297.0
    };

    let m = margins_mm.clamped();
    let (left, right) = clamp_margin_pair(f64::from(m.left), f64::from(m.right), page_w);
    let (top, bottom) = clamp_margin_pair(f64::from(m.top), f64::from(m.bottom), page_h);

    let printable = RectMm {
        x: left,
        y: top,
        w: (page_w - left - right).max(1.0),
        h: (page_h - top - bottom).max(1.0),
    };

    let fit_mm_per_px = (printable.w / iw).min(printable.h / ih);
    let fill_mm_per_px = (printable.w / iw).max(printable.h / ih);
    let dpi = if source_dpi.is_finite() {
        f64::from(source_dpi).clamp(1.0, 4800.0)
    } else {
        f64::from(DEFAULT_SOURCE_DPI)
    };
    let scale_pct = if custom_scale_pct.is_finite() {
        f64::from(custom_scale_pct).clamp(
            f64::from(MIN_CUSTOM_SCALE_PCT),
            f64::from(MAX_CUSTOM_SCALE_PCT),
        )
    } else {
        100.0
    };

    let mm_per_px = match scale_mode {
        PrintScaleMode::Fit => fit_mm_per_px,
        PrintScaleMode::Fill => fill_mm_per_px,
        PrintScaleMode::ActualSize => MM_PER_INCH / dpi,
        PrintScaleMode::CustomScale => fit_mm_per_px * (scale_pct / 100.0),
    }
    .max(1e-6);

    let img_w_mm = iw * mm_per_px;
    let img_h_mm = ih * mm_per_px;

    let img_x = printable.x
        + match alignment.horizontal {
            HorizontalAlign::Left => 0.0,
            HorizontalAlign::Center => (printable.w - img_w_mm) * 0.5,
            HorizontalAlign::Right => printable.w - img_w_mm,
        };
    let img_y = printable.y
        + match alignment.vertical {
            VerticalAlign::Top => 0.0,
            VerticalAlign::Center => (printable.h - img_h_mm) * 0.5,
            VerticalAlign::Bottom => printable.h - img_h_mm,
        };

    let image_rect = RectMm {
        x: img_x,
        y: img_y,
        w: img_w_mm,
        h: img_h_mm,
    };

    let vis_x0 = image_rect.x.max(printable.x);
    let vis_y0 = image_rect.y.max(printable.y);
    let vis_x1 = image_rect.max_x().min(printable.max_x());
    let vis_y1 = image_rect.max_y().min(printable.max_y());
    let visible_rect = RectMm {
        x: vis_x0,
        y: vis_y0,
        w: (vis_x1 - vis_x0).max(0.0),
        h: (vis_y1 - vis_y0).max(0.0),
    };

    let u0 = ((visible_rect.x - image_rect.x) / image_rect.w).clamp(0.0, 1.0);
    let v0 = ((visible_rect.y - image_rect.y) / image_rect.h).clamp(0.0, 1.0);
    let u1 = ((visible_rect.max_x() - image_rect.x) / image_rect.w).clamp(0.0, 1.0);
    let v1 = ((visible_rect.max_y() - image_rect.y) / image_rect.h).clamp(0.0, 1.0);

    let clipped = u0 > 1e-4 || v0 > 1e-4 || u1 < 1.0 - 1e-4 || v1 < 1.0 - 1e-4;
    let effective_dpi = MM_PER_INCH / mm_per_px;

    PrintLayout {
        page_size_mm: (page_w, page_h),
        printable_rect_mm: printable,
        image_rect_mm: image_rect,
        visible_rect_mm: visible_rect,
        src_uv: SourceUvRect { u0, v0, u1, v1 },
        effective_dpi,
        clipped,
    }
}

fn clamp_margin_pair(a: f64, b: f64, total: f64) -> (f64, f64) {
    let max_sum = (total - 1.0).max(0.0);
    let sum = a + b;
    if sum <= max_sum || sum <= 1e-9 {
        (a.max(0.0), b.max(0.0))
    } else {
        let scale = max_sum / sum;
        (a * scale, b * scale)
    }
}

/// Extracts an embedded resolution DPI from parsed EXIF metadata if present and sensible.
pub fn extract_dpi_from_metadata(meta: &crate::codec::ImageMetadata) -> Option<f32> {
    let mut x_res: Option<f32> = None;
    let mut is_cm = false;
    for entry in &meta.exif {
        let key_lower = entry.key.to_ascii_lowercase();
        if key_lower == "xresolution" || key_lower == "x resolution" {
            let token = entry.value.split_whitespace().next().unwrap_or("");
            if let Ok(v) = token.parse::<f32>()
                && v.is_finite()
                && v > 0.0
            {
                x_res = Some(v);
            }
        } else if key_lower == "resolutionunit" || key_lower == "resolution unit" {
            let val_lower = entry.value.to_ascii_lowercase();
            if val_lower.contains("cm") || val_lower.contains("centimeter") {
                is_cm = true;
            }
        }
    }
    let dpi = x_res.map(|v| if is_cm { v * 2.54 } else { v })?;
    if (10.0..=2400.0).contains(&dpi) {
        Some(dpi)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn orientation_swaps_paper_dimensions() {
        let portrait = PaperSize::A4.size_mm(PrintOrientation::Portrait);
        let landscape = PaperSize::A4.size_mm(PrintOrientation::Landscape);
        assert!(approx(portrait.0, 210.0) && approx(portrait.1, 297.0));
        assert!(approx(landscape.0, 297.0) && approx(landscape.1, 210.0));
        assert_eq!(
            PrintOrientation::auto_for_image(1920, 1080),
            PrintOrientation::Landscape
        );
        assert_eq!(
            PrintOrientation::auto_for_image(1080, 1920),
            PrintOrientation::Portrait
        );
    }

    #[test]
    fn fit_layout_respects_margins_aspect_and_alignment() {
        // 2000x1000 (2:1) on A4 portrait (210x297) with 10mm uniform margins -> printable 190x277.
        // Fit width = 190mm, height = 95mm, centered vertically at y = 10 + (277 - 95)/2 = 101mm.
        let layout = compute_print_layout(
            (2000, 1000),
            PaperSize::A4.size_mm(PrintOrientation::Portrait),
            PrintMarginsMm::uniform(10.0),
            PrintScaleMode::Fit,
            100.0,
            96.0,
            PrintAlignment::CENTER,
        );
        assert!(!layout.clipped);
        assert!(approx(layout.printable_rect_mm.w, 190.0));
        assert!(approx(layout.printable_rect_mm.h, 277.0));
        assert!(approx(layout.visible_rect_mm.x, 10.0));
        assert!(approx(layout.visible_rect_mm.y, 101.0));
        assert!(approx(layout.visible_rect_mm.w, 190.0));
        assert!(approx(layout.visible_rect_mm.h, 95.0));
        assert!(approx(layout.src_uv.u0, 0.0) && approx(layout.src_uv.u1, 1.0));
        assert!(approx(layout.src_uv.v0, 0.0) && approx(layout.src_uv.v1, 1.0));

        // Bottom-right alignment snaps to bottom edge of printable area.
        let br = compute_print_layout(
            (2000, 1000),
            PaperSize::A4.size_mm(PrintOrientation::Portrait),
            PrintMarginsMm::uniform(10.0),
            PrintScaleMode::Fit,
            100.0,
            96.0,
            PrintAlignment::new(HorizontalAlign::Right, VerticalAlign::Bottom),
        );
        assert!(approx(br.visible_rect_mm.max_y(), 287.0));
    }

    #[test]
    fn fill_layout_crops_overflow_axis_accurately() {
        // 2000x1000 (2:1) filling square 100x100 printable area (120x120 page with 10mm margins).
        // Scaled image is 200x100; centered crops horizontal UV to [0.25, 0.75].
        let layout = compute_print_layout(
            (2000, 1000),
            (120.0, 120.0),
            PrintMarginsMm::uniform(10.0),
            PrintScaleMode::Fill,
            100.0,
            96.0,
            PrintAlignment::CENTER,
        );
        assert!(layout.clipped);
        assert!(approx(layout.visible_rect_mm.x, 10.0));
        assert!(approx(layout.visible_rect_mm.y, 10.0));
        assert!(approx(layout.visible_rect_mm.w, 100.0));
        assert!(approx(layout.visible_rect_mm.h, 100.0));
        assert!(approx(layout.src_uv.u0, 0.25) && approx(layout.src_uv.u1, 0.75));
        assert!(approx(layout.src_uv.v0, 0.0) && approx(layout.src_uv.v1, 1.0));

        let px_rect = layout.source_pixel_rect((2000, 1000));
        assert_eq!(
            px_rect,
            SourcePixelRect {
                x: 500,
                y: 0,
                width: 1000,
                height: 1000,
            }
        );

        // Left-aligned fill keeps left half [0.0, 0.5].
        let left = compute_print_layout(
            (2000, 1000),
            (120.0, 120.0),
            PrintMarginsMm::uniform(10.0),
            PrintScaleMode::Fill,
            100.0,
            96.0,
            PrintAlignment::new(HorizontalAlign::Left, VerticalAlign::Center),
        );
        assert!(approx(left.src_uv.u0, 0.0) && approx(left.src_uv.u1, 0.5));
    }

    #[test]
    fn actual_size_dpi_and_custom_scale_behave_accurately() {
        // 300x600 px at 300 DPI = exactly 1x2 inches = 25.4 x 50.8 mm.
        let actual = compute_print_layout(
            (300, 600),
            PaperSize::Letter.size_mm(PrintOrientation::Portrait),
            PrintMarginsMm::uniform(12.7),
            PrintScaleMode::ActualSize,
            100.0,
            300.0,
            PrintAlignment::CENTER,
        );
        assert!(!actual.clipped);
        assert!(approx(actual.visible_rect_mm.w, 25.4));
        assert!(approx(actual.visible_rect_mm.h, 50.8));
        assert!(approx(actual.effective_dpi, 300.0));

        // Oversized 3000x3000 px at 100 DPI = 762x762 mm, clipped to Letter printable area (190.5 x 254.0 mm).
        let huge = compute_print_layout(
            (3000, 3000),
            PaperSize::Letter.size_mm(PrintOrientation::Portrait),
            PrintMarginsMm::uniform(12.7),
            PrintScaleMode::ActualSize,
            100.0,
            100.0,
            PrintAlignment::CENTER,
        );
        assert!(huge.clipped);
        assert!(approx(huge.visible_rect_mm.w, 190.5));
        assert!(approx(huge.visible_rect_mm.h, 254.0));
        assert!(approx(huge.effective_dpi, 100.0));

        // CustomScale 50% produces half the dimensions of Fit.
        let fit = compute_print_layout(
            (1600, 900),
            PaperSize::Letter.size_mm(PrintOrientation::Landscape),
            PrintMarginsMm::uniform(10.0),
            PrintScaleMode::Fit,
            100.0,
            96.0,
            PrintAlignment::CENTER,
        );
        let half = compute_print_layout(
            (1600, 900),
            PaperSize::Letter.size_mm(PrintOrientation::Landscape),
            PrintMarginsMm::uniform(10.0),
            PrintScaleMode::CustomScale,
            50.0,
            96.0,
            PrintAlignment::CENTER,
        );
        assert!(approx(half.visible_rect_mm.w, fit.visible_rect_mm.w * 0.5));
        assert!(approx(half.visible_rect_mm.h, fit.visible_rect_mm.h * 0.5));
        assert!(approx(half.effective_dpi, fit.effective_dpi * 2.0));
    }

    #[test]
    fn oversized_margins_clamp_safely_and_device_mapping_subtracts_physical_offset() {
        // Margins larger than the sheet clamp proportionally leaving >= 1 mm printable area.
        let layout = compute_print_layout(
            (100, 100),
            (100.0, 100.0),
            PrintMarginsMm::uniform(80.0),
            PrintScaleMode::Fit,
            100.0,
            96.0,
            PrintAlignment::CENTER,
        );
        assert!(layout.printable_rect_mm.w >= 1.0);
        assert!(layout.printable_rect_mm.h >= 1.0);

        // 600 DPI Letter printer with 0.25 in (150 px) physical offset; 0.5 in (12.7 mm) margin -> device x = 150 px.
        let metrics = PrinterDeviceMetrics {
            dpi_x: 600.0,
            dpi_y: 600.0,
            physical_width_px: 5100,
            physical_height_px: 6600,
            physical_offset_x_px: 150,
            physical_offset_y_px: 150,
            printable_width_px: 4800,
            printable_height_px: 6300,
        };
        let page_mm = metrics.physical_page_mm();
        assert!(approx(page_mm.0, 215.9) && approx(page_mm.1, 279.4));

        let letter_fit = compute_print_layout(
            (850, 1100),
            page_mm,
            PrintMarginsMm::uniform(12.7),
            PrintScaleMode::Fit,
            100.0,
            96.0,
            PrintAlignment::CENTER,
        );
        let clip = letter_fit.device_clip_rect(&metrics);
        assert_eq!(clip.x, 150);
        assert_eq!(clip.y, 150);
        assert_eq!(clip.width, 4500);
        assert_eq!(clip.height, 6000);
    }
}
