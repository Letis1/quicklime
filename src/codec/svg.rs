use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use super::{DecodedFrame, DecodedImage, ImageMetadata, LoopCount, OutputColorProfile};

/// Maximum side length for the initial base SVG raster bitmap.
pub const SVG_BASE_MAX_SIDE: f32 = 4096.0;
/// Minimum zoom factor above base raster resolution that triggers vector re-rasterization.
pub const SVG_RERASTER_MIN_ZOOM: f32 = 1.05;
/// Maximum single-axis texture dimension allocated for a zoomed SVG region.
pub const SVG_MAX_TEXTURE_DIM: u32 = 4096;
/// Maximum RGBA pixel count allocated for a zoomed SVG region (16 MP = 64 MiB).
pub const SVG_MAX_PIXEL_BUDGET: u64 = 16 * 1024 * 1024;
/// Viewport overscan ratio on each side so small pans stay within the rasterized region.
pub const SVG_OVERSCAN_RATIO: f32 = 0.25;
/// Lower bound for per-side overscan margin in physical pixels.
pub const SVG_MIN_OVERSCAN_PX: f32 = 32.0;
/// Upper bound for per-side overscan margin in physical pixels.
pub const SVG_MAX_OVERSCAN_PX: f32 = 256.0;
/// Relative zoom tolerance within which an existing vector region is considered up-to-date.
pub const SVG_ZOOM_MATCH_TOLERANCE: f32 = 0.02;
/// Minimum ratio of `current_zoom / region.target_zoom` before a stale high-res detail patch is dropped.
pub const SVG_MIN_REUSE_SCALE_RATIO: f32 = 0.5;

/// Retained parsed SVG vector tree paired with the base raster coordinate scale.
#[derive(Clone)]
pub struct SvgVectorSource {
    tree: Arc<resvg::usvg::Tree>,
    base_scale: f32,
    base_size: [u32; 2],
    approx_bytes: usize,
}

impl fmt::Debug for SvgVectorSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let size = self.tree.size();
        f.debug_struct("SvgVectorSource")
            .field("tree_size", &(size.width(), size.height()))
            .field("base_scale", &self.base_scale)
            .field("base_size", &self.base_size)
            .field("approx_bytes", &self.approx_bytes)
            .finish()
    }
}

/// Planned sub-region of an SVG in base-frame pixel coordinates and its target RGBA texture size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgZoomRegion {
    /// Top-left corner in base-frame pixel coordinates.
    pub origin: [f32; 2],
    /// Width and height in base-frame pixel coordinates.
    pub size: [f32; 2],
    /// Output RGBA texture dimensions in pixels.
    pub tex_size: [u32; 2],
    /// Effective viewport zoom (physical screen pixels per base-frame pixel) planned for this region.
    pub target_zoom: f32,
}

impl SvgZoomRegion {
    /// Returns true if this region covers `[vis_min, vis_max]` at a zoom matching `current_zoom`.
    pub fn covers_visible(self, vis_min: [f32; 2], vis_max: [f32; 2], current_zoom: f32) -> bool {
        if !current_zoom.is_finite() || current_zoom <= 0.0 || self.target_zoom <= 0.0 {
            return false;
        }
        let rel_diff = (current_zoom - self.target_zoom).abs() / current_zoom.max(1e-4);
        if rel_diff > SVG_ZOOM_MATCH_TOLERANCE {
            return false;
        }
        let eps = 1e-3;
        self.origin[0] <= vis_min[0] + eps
            && self.origin[1] <= vis_min[1] + eps
            && (self.origin[0] + self.size[0]) >= vis_max[0] - eps
            && (self.origin[1] + self.size[1]) >= vis_max[1] - eps
    }

    /// Returns true if an already-uploaded vector region can remain displayed while a new zoom rasterizes.
    pub fn is_scale_reusable(self, current_zoom: f32) -> bool {
        current_zoom.is_finite()
            && current_zoom > SVG_RERASTER_MIN_ZOOM
            && self.target_zoom > 0.0
            && (current_zoom / self.target_zoom) >= SVG_MIN_REUSE_SCALE_RATIO
    }
}

/// Completed straight-alpha RGBA8 rasterization for an [`SvgZoomRegion`].
#[derive(Debug, Clone)]
pub struct SvgRasterizedRegion {
    pub region: SvgZoomRegion,
    pub rgba: Vec<u8>,
}

impl SvgVectorSource {
    /// Returns the dimensions of the initial base raster frame in pixels.
    pub fn base_size(&self) -> [u32; 2] {
        self.base_size
    }

    /// Returns the uniform scale factor that mapped SVG coordinates to base-frame pixels.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn base_scale(&self) -> f32 {
        self.base_scale
    }

    /// Returns the approximate RAM footprint of the retained SVG tree for cache accounting.
    pub fn approx_bytes(&self) -> usize {
        self.approx_bytes
    }

    /// Computes the `tiny_skia` transform mapping SVG coordinates into `region`'s output pixmap.
    pub fn region_transform(&self, region: SvgZoomRegion) -> Option<resvg::tiny_skia::Transform> {
        if !self.base_scale.is_finite()
            || self.base_scale <= 0.0
            || region.tex_size[0] == 0
            || region.tex_size[1] == 0
            || !region.origin[0].is_finite()
            || !region.origin[1].is_finite()
            || !region.size[0].is_finite()
            || !region.size[1].is_finite()
            || region.size[0] <= 0.0
            || region.size[1] <= 0.0
        {
            return None;
        }
        let px_per_img_x = region.tex_size[0] as f32 / region.size[0];
        let px_per_img_y = region.tex_size[1] as f32 / region.size[1];
        let sx = self.base_scale * px_per_img_x;
        let sy = self.base_scale * px_per_img_y;
        let tx = -region.origin[0] * px_per_img_x;
        let ty = -region.origin[1] * px_per_img_y;
        if !sx.is_finite() || !sy.is_finite() || !tx.is_finite() || !ty.is_finite() {
            return None;
        }
        Some(resvg::tiny_skia::Transform::from_scale(sx, sy).post_translate(tx, ty))
    }

    /// Rasterizes `region` from the retained vector tree into straight-alpha RGBA8 pixels.
    pub fn rasterize_region(&self, region: SvgZoomRegion) -> Result<SvgRasterizedRegion, String> {
        let [tex_w, tex_h] = region.tex_size;
        if tex_w == 0 || tex_h == 0 {
            return Err("SVG zoom region texture dimensions must be positive".to_owned());
        }
        let total_px = u64::from(tex_w).saturating_mul(u64::from(tex_h));
        if total_px > SVG_MAX_PIXEL_BUDGET {
            return Err("SVG zoom region exceeds pixel budget".to_owned());
        }
        let transform = self
            .region_transform(region)
            .ok_or_else(|| "invalid SVG zoom region transform".to_owned())?;

        let mut pixmap = resvg::tiny_skia::Pixmap::new(tex_w, tex_h)
            .ok_or_else(|| "failed to allocate SVG zoom pixmap".to_owned())?;
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());

        let mut rgba = pixmap.take();
        unpremultiply_rgba_in_place(&mut rgba);
        Ok(SvgRasterizedRegion { region, rgba })
    }
}

fn viewport_image_top_left(
    image_size: [u32; 2],
    viewport_size: [u32; 2],
    pan_offset: [f32; 2],
    zoom: f32,
    smooth: bool,
) -> (f32, f32) {
    let vp_w = viewport_size[0] as f32;
    let vp_h = viewport_size[1] as f32;
    let scaled_w = image_size[0] as f32 * zoom;
    let scaled_h = image_size[1] as f32 * zoom;
    let is_one_to_one = (zoom - 1.0).abs() < 0.0001;
    let raw_tl_x = vp_w * 0.5 + pan_offset[0] - scaled_w * 0.5;
    let raw_tl_y = vp_h * 0.5 + pan_offset[1] - scaled_h * 0.5;
    if is_one_to_one || !smooth {
        ((raw_tl_x + 0.5).floor(), (raw_tl_y + 0.5).floor())
    } else {
        (raw_tl_x, raw_tl_y)
    }
}

/// Computes the visible base-frame rectangle `([min_x, min_y], [max_x, max_y])` inside the viewport.
pub fn compute_visible_image_rect(
    image_size: [u32; 2],
    viewport_size: [u32; 2],
    pan_offset: [f32; 2],
    zoom: f32,
    smooth: bool,
) -> Option<([f32; 2], [f32; 2])> {
    if image_size[0] == 0
        || image_size[1] == 0
        || viewport_size[0] == 0
        || viewport_size[1] == 0
        || !zoom.is_finite()
        || zoom <= 0.0
        || !pan_offset[0].is_finite()
        || !pan_offset[1].is_finite()
    {
        return None;
    }

    let img_w = image_size[0] as f32;
    let img_h = image_size[1] as f32;
    let vp_w = viewport_size[0] as f32;
    let vp_h = viewport_size[1] as f32;
    let (tl_x, tl_y) = viewport_image_top_left(image_size, viewport_size, pan_offset, zoom, smooth);

    let min_x = ((0.0 - tl_x) / zoom).clamp(0.0, img_w);
    let max_x = ((vp_w - tl_x) / zoom).clamp(0.0, img_w);
    let min_y = ((0.0 - tl_y) / zoom).clamp(0.0, img_h);
    let max_y = ((vp_h - tl_y) / zoom).clamp(0.0, img_h);

    if max_x <= min_x || max_y <= min_y {
        return None;
    }
    Some(([min_x, min_y], [max_x, max_y]))
}

/// Plans an overscanned, pixel-budget-bounded SVG re-rasterization region for the current camera.
pub fn compute_svg_zoom_region(
    image_size: [u32; 2],
    viewport_size: [u32; 2],
    pan_offset: [f32; 2],
    zoom: f32,
    smooth: bool,
    max_texture_dim: u32,
) -> Option<SvgZoomRegion> {
    if !zoom.is_finite() || zoom <= SVG_RERASTER_MIN_ZOOM || max_texture_dim == 0 {
        return None;
    }
    compute_visible_image_rect(image_size, viewport_size, pan_offset, zoom, smooth)?;

    let img_w = image_size[0] as f32;
    let img_h = image_size[1] as f32;
    let vp_w = viewport_size[0] as f32;
    let vp_h = viewport_size[1] as f32;
    let scaled_w = img_w * zoom;
    let scaled_h = img_h * zoom;
    let (tl_x, tl_y) = viewport_image_top_left(image_size, viewport_size, pan_offset, zoom, smooth);

    let overscan_x = (vp_w * SVG_OVERSCAN_RATIO).clamp(SVG_MIN_OVERSCAN_PX, SVG_MAX_OVERSCAN_PX);
    let overscan_y = (vp_h * SVG_OVERSCAN_RATIO).clamp(SVG_MIN_OVERSCAN_PX, SVG_MAX_OVERSCAN_PX);

    let clip_axis = |tl: f32, scaled: f32, vp: f32, overscan: f32, img_dim: f32| -> (f32, f32) {
        let want_min = (-overscan).floor();
        let want_max = (vp + overscan).ceil();
        let rx0 = if want_min <= tl {
            0.0
        } else {
            ((want_min - tl) / zoom).clamp(0.0, img_dim)
        };
        let rx1 = if want_max >= tl + scaled {
            img_dim
        } else {
            ((want_max - tl) / zoom).clamp(0.0, img_dim)
        };
        (rx0, rx1)
    };

    let (rx0, rx1) = clip_axis(tl_x, scaled_w, vp_w, overscan_x, img_w);
    let (ry0, ry1) = clip_axis(tl_y, scaled_h, vp_h, overscan_y, img_h);
    let rw = rx1 - rx0;
    let rh = ry1 - ry0;
    if rw <= 0.0 || rh <= 0.0 {
        return None;
    }

    let effective_max_dim = SVG_MAX_TEXTURE_DIM.min(max_texture_dim).max(1);
    let max_dim_f = f64::from(effective_max_dim);
    let ideal_w = (f64::from(rw) * f64::from(zoom)).max(1.0);
    let ideal_h = (f64::from(rh) * f64::from(zoom)).max(1.0);

    let dim_scale = (max_dim_f / ideal_w).min(max_dim_f / ideal_h).min(1.0);
    let scaled_pw = ideal_w * dim_scale;
    let scaled_ph = ideal_h * dim_scale;
    let budget_f = SVG_MAX_PIXEL_BUDGET as f64;
    let cap_scale = if scaled_pw * scaled_ph > budget_f {
        dim_scale * (budget_f / (scaled_pw * scaled_ph)).sqrt()
    } else {
        dim_scale
    };

    let (tex_w, tex_h) = if cap_scale < 1.0 {
        (
            (ideal_w * cap_scale).floor().clamp(1.0, max_dim_f) as u32,
            (ideal_h * cap_scale).floor().clamp(1.0, max_dim_f) as u32,
        )
    } else {
        (
            ideal_w.round().clamp(1.0, max_dim_f) as u32,
            ideal_h.round().clamp(1.0, max_dim_f) as u32,
        )
    };

    Some(SvgZoomRegion {
        origin: [rx0, ry0],
        size: [rw, rh],
        tex_size: [tex_w, tex_h],
        target_zoom: zoom,
    })
}

pub(crate) fn unpremultiply_rgba_in_place(rgba: &mut [u8]) {
    // tiny_skia renders premultiplied RGBA; convert back to straight alpha for sRGB compositing.
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let a16 = u16::from(a);
            px[0] = ((u16::from(px[0]) * 255 + a16 / 2) / a16).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + a16 / 2) / a16).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + a16 / 2) / a16).min(255) as u8;
        }
    }
}

fn find_installed_family(
    db: &resvg::usvg::fontdb::Database,
    candidates: &[&str],
) -> Option<String> {
    for &candidate in candidates {
        if db.faces().any(|face| {
            face.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(candidate))
        }) {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn svg_fonts() -> &'static (resvg::usvg::FontdbResolver, String) {
    static FONTS: OnceLock<(resvg::usvg::FontdbResolver, String)> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();

        let (sans_candidates, serif_candidates, mono_candidates): (&[&str], &[&str], &[&str]) =
            if cfg!(target_os = "windows") {
                (
                    &["Segoe UI", "Arial", "Calibri"],
                    &["Times New Roman", "Georgia"],
                    &["Consolas", "Courier New"],
                )
            } else {
                (
                    &[
                        "DejaVu Sans",
                        "Liberation Sans",
                        "Noto Sans",
                        "Ubuntu",
                        "Helvetica",
                        "Arial",
                    ],
                    &["DejaVu Serif", "Liberation Serif", "Noto Serif", "Times"],
                    &[
                        "DejaVu Sans Mono",
                        "Liberation Mono",
                        "Noto Sans Mono",
                        "Menlo",
                        "Courier",
                    ],
                )
            };

        let sans = find_installed_family(&db, sans_candidates);
        if let Some(family) = &sans {
            db.set_sans_serif_family(family);
        }
        if let Some(family) = find_installed_family(&db, serif_candidates) {
            db.set_serif_family(family);
        }
        if let Some(family) = find_installed_family(&db, mono_candidates) {
            db.set_monospace_family(family);
        }

        let default_family = sans
            .or_else(|| {
                db.faces()
                    .find_map(|face| face.families.first().map(|(name, _)| name.clone()))
            })
            .unwrap_or_else(|| "sans-serif".to_owned());

        (resvg::usvg::FontdbResolver::new(move || db), default_family)
    })
}

pub(crate) fn decode_svg(bytes: &[u8], max_bytes: usize) -> Result<DecodedImage, String> {
    let (font_resolver, default_family) = svg_fonts();
    let opt = resvg::usvg::Options {
        font_family: default_family.clone(),
        ..Default::default()
    };
    let mut resolvers = resvg::usvg::Resolvers {
        font: font_resolver,
        ..Default::default()
    };
    // Disallow relative filesystem image href resolution so untrusted/archive SVGs never probe CWD.
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
    let tree = resvg::usvg::Tree::from_data(bytes, &opt, &resolvers)
        .map_err(|err| format!("SVG parse failed: {err}"))?;

    let size = tree.size();
    let src_w = size.width().max(1.0);
    let src_h = size.height().max(1.0);
    let mut scale = (SVG_BASE_MAX_SIDE / src_w)
        .min(SVG_BASE_MAX_SIDE / src_h)
        .min(1.0);

    let mut width = (src_w * scale).round().max(1.0) as u32;
    let mut height = (src_h * scale).round().max(1.0) as u32;
    let needed = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if needed > max_bytes && needed > 0 {
        let shrink = (max_bytes as f32 / needed as f32).sqrt();
        scale *= shrink;
        width = (src_w * scale).round().max(1.0) as u32;
        height = (src_h * scale).round().max(1.0) as u32;
    }

    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "failed to allocate SVG raster pixmap".to_owned())?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let mut rgba = pixmap.take();
    unpremultiply_rgba_in_place(&mut rgba);

    let approx_bytes = bytes
        .len()
        .saturating_mul(4)
        .clamp(16 * 1024, 64 * 1024 * 1024);
    let vector_source = Arc::new(SvgVectorSource {
        tree: Arc::new(tree),
        base_scale: scale,
        base_size: [width, height],
        approx_bytes,
    });

    Ok(DecodedImage {
        frames: vec![Arc::new(DecodedFrame {
            width,
            height,
            rgba,
            delay: Duration::from_millis(100),
        })],
        overview: None,
        svg: Some(vector_source),
        format_name: "SVG",
        loop_count: LoopCount::Infinite,
        is_multi_page: false,
        truncated_frames: false,
        metadata: ImageMetadata::default(),
        color_target: OutputColorProfile::srgb(),
        stream: None,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        SVG_MAX_PIXEL_BUDGET, SVG_MAX_TEXTURE_DIM, SvgVectorSource, compute_svg_zoom_region,
        compute_visible_image_rect,
    };
    use crate::codec::{DecodedImage, decode_bytes};

    #[test]
    fn svg_vector_source_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SvgVectorSource>();
        assert_send_sync::<DecodedImage>();
    }

    #[test]
    fn svg_zoom_region_math_covers_viewport_with_overscan_and_respects_budget() {
        // No vector re-rasterization at or below base resolution.
        assert!(
            compute_svg_zoom_region([400, 300], [1280, 800], [0.0, 0.0], 0.5, true, 4096).is_none()
        );
        assert!(
            compute_svg_zoom_region([400, 300], [1280, 800], [0.0, 0.0], 1.0, true, 4096).is_none()
        );
        assert!(
            compute_svg_zoom_region([400, 300], [1280, 800], [0.0, 0.0], 1.05, true, 4096)
                .is_none()
        );

        // Zoomed-in view covers visible rect with overscan and absorbs small pans.
        let zoom = 8.0;
        let region =
            compute_svg_zoom_region([400, 300], [1280, 800], [120.0, -80.0], zoom, true, 4096)
                .expect("zoomed SVG region");
        let (vis_min, vis_max) =
            compute_visible_image_rect([400, 300], [1280, 800], [120.0, -80.0], zoom, true)
                .expect("visible rect");
        assert!(region.covers_visible(vis_min, vis_max, zoom));

        // Small pan (40 px) stays inside the 256 px overscan margin.
        let (pan_min, pan_max) =
            compute_visible_image_rect([400, 300], [1280, 800], [160.0, -60.0], zoom, true)
                .expect("small pan visible rect");
        assert!(region.covers_visible(pan_min, pan_max, zoom));

        // Large pan (400 px) exits overscan and triggers a new region.
        let (far_min, far_max) =
            compute_visible_image_rect([400, 300], [1280, 800], [520.0, -80.0], zoom, true)
                .expect("large pan visible rect");
        assert!(!region.covers_visible(far_min, far_max, zoom));

        // Zoom change beyond 2% triggers re-rasterization, while scale reuse allows smooth fallback.
        assert!(!region.covers_visible(vis_min, vis_max, zoom * 1.18));
        assert!(region.is_scale_reusable(zoom * 1.5));
        assert!(region.is_scale_reusable(zoom * 0.75));
        assert!(!region.is_scale_reusable(zoom * 0.4));
        assert!(!region.is_scale_reusable(1.0));

        // Extreme zoom (64x) and oversized viewport stay strictly within pixel and texture caps.
        let extreme =
            compute_svg_zoom_region([4096, 4096], [1280, 800], [0.0, 0.0], 64.0, true, 4096)
                .expect("extreme zoom region");
        assert!(extreme.tex_size[0] <= SVG_MAX_TEXTURE_DIM);
        assert!(extreme.tex_size[1] <= SVG_MAX_TEXTURE_DIM);
        assert!(
            u64::from(extreme.tex_size[0]) * u64::from(extreme.tex_size[1]) <= SVG_MAX_PIXEL_BUDGET
        );

        let capped =
            compute_svg_zoom_region([4096, 4096], [6000, 6000], [0.0, 0.0], 4.0, true, 1024)
                .expect("capped texture dim region");
        assert!(capped.tex_size[0] <= 1024);
        assert!(capped.tex_size[1] <= 1024);
        assert!(
            u64::from(capped.tex_size[0]) * u64::from(capped.tex_size[1]) <= SVG_MAX_PIXEL_BUDGET
        );
    }

    #[test]
    fn svg_region_transform_clips_and_scales_large_and_small_svgs() {
        // Oversized 8192x8192 SVG is initially capped at 4096x4096 (base_scale = 0.5).
        let big_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8192" height="8192">
            <rect x="0" y="0" width="4096" height="4096" fill="rgb(220, 40, 40)"/>
            <rect x="4096" y="0" width="4096" height="4096" fill="rgb(40, 220, 40)"/>
            <rect x="0" y="4096" width="4096" height="4096" fill="rgb(40, 40, 220)"/>
            <rect x="4096" y="4096" width="4096" height="4096" fill="rgb(220, 220, 40)"/>
        </svg>"#;
        let decoded = decode_bytes(big_svg, Some("svg")).expect("decode large svg");
        assert_eq!(decoded.dimensions(), (4096, 4096));
        let source = decoded.svg.expect("svg source retained");
        assert!((source.base_scale() - 0.5).abs() < 1e-5);

        let region = compute_svg_zoom_region([4096, 4096], [256, 256], [0.0, 0.0], 4.0, true, 4096)
            .expect("center zoom region");
        let xf = source.region_transform(region).expect("region transform");

        // Top-left of base region maps to pixmap (0, 0); bottom-right maps to (tex_w, tex_h).
        let mut pts = [
            resvg::tiny_skia::Point::from_xy(
                region.origin[0] / source.base_scale(),
                region.origin[1] / source.base_scale(),
            ),
            resvg::tiny_skia::Point::from_xy(
                (region.origin[0] + region.size[0]) / source.base_scale(),
                (region.origin[1] + region.size[1]) / source.base_scale(),
            ),
        ];
        xf.map_points(&mut pts);
        assert!(
            pts[0].x.abs() < 1e-2 && pts[0].y.abs() < 1e-2,
            "p0={:?}",
            pts[0]
        );
        assert!(
            (pts[1].x - region.tex_size[0] as f32).abs() < 1e-2
                && (pts[1].y - region.tex_size[1] as f32).abs() < 1e-2,
            "p1={:?} tex={:?}",
            pts[1],
            region.tex_size
        );

        let raster = source.rasterize_region(region).expect("rasterize center");
        let w = raster.region.tex_size[0] as usize;
        let h = raster.region.tex_size[1] as usize;
        let sample = |x: usize, y: usize| -> [u8; 4] {
            let idx = (y * w + x) * 4;
            [
                raster.rgba[idx],
                raster.rgba[idx + 1],
                raster.rgba[idx + 2],
                raster.rgba[idx + 3],
            ]
        };
        // Each quadrant around the center matches the four colored SVG quadrants.
        let tl = sample(w / 4, h / 4);
        let tr = sample(3 * w / 4, h / 4);
        let bl = sample(w / 4, 3 * h / 4);
        let br = sample(3 * w / 4, 3 * h / 4);
        assert!(tl[0] > 200 && tl[1] < 60 && tl[2] < 60, "tl={tl:?}");
        assert!(tr[1] > 200 && tr[0] < 60 && tr[2] < 60, "tr={tr:?}");
        assert!(bl[2] > 200 && bl[0] < 60 && bl[1] < 60, "bl={bl:?}");
        assert!(br[0] > 200 && br[1] > 200 && br[2] < 60, "br={br:?}");
    }

    #[test]
    fn svg_rerasterized_diagonal_edge_is_crisper_than_upscaled_base_raster() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">
            <rect width="64" height="64" fill="rgb(10, 10, 10)"/>
            <polygon points="0,0 64,0 0,64" fill="rgb(245, 245, 245)"/>
        </svg>"#;
        let decoded = decode_bytes(svg, Some("svg")).expect("decode diagonal svg");
        let base = &decoded.frames[0];
        let source = decoded.svg.expect("svg source retained");

        let zoom = 16.0;
        let region = compute_svg_zoom_region([64, 64], [256, 256], [0.0, 0.0], zoom, true, 4096)
            .expect("diagonal region");
        let raster = source.rasterize_region(region).expect("rasterize diagonal");

        // Count intermediate-gray pixels across the middle row (y = tex_h / 2) where the 45° diagonal crosses.
        let w = raster.region.tex_size[0] as usize;
        let h = raster.region.tex_size[1] as usize;
        let mid_y = h / 2;
        let vector_transition_px = (0..w)
            .filter(|&x| {
                let r = raster.rgba[(mid_y * w + x) * 4];
                r > 30 && r < 225
            })
            .count();

        // Simulate bilinear upscaling of the 64x64 base raster across the exact same row.
        let img_y = region.origin[1] + (mid_y as f32 + 0.5) * (region.size[1] / h as f32);
        let sample_base_bilinear = |ix: f32, iy: f32| -> u8 {
            let fx = (ix - 0.5).clamp(0.0, 63.0);
            let fy = (iy - 0.5).clamp(0.0, 63.0);
            let x0 = fx.floor() as usize;
            let y0 = fy.floor() as usize;
            let x1 = (x0 + 1).min(63);
            let y1 = (y0 + 1).min(63);
            let tx = fx - x0 as f32;
            let ty = fy - y0 as f32;
            let get = |x: usize, y: usize| f32::from(base.rgba[(y * 64 + x) * 4]);
            let top = get(x0, y0) * (1.0 - tx) + get(x1, y0) * tx;
            let bot = get(x0, y1) * (1.0 - tx) + get(x1, y1) * tx;
            (top * (1.0 - ty) + bot * ty).round() as u8
        };
        let base_transition_px = (0..w)
            .filter(|&x| {
                let img_x = region.origin[0] + (x as f32 + 0.5) * (region.size[0] / w as f32);
                let r = sample_base_bilinear(img_x, img_y);
                r > 30 && r < 225
            })
            .count();

        assert!(
            vector_transition_px <= 3,
            "expected razor-sharp re-rasterized diagonal edge (<= 3 transition px), got {vector_transition_px}"
        );
        assert!(
            base_transition_px >= 12,
            "expected upscaled base raster diagonal to blur across >= 12 px, got {base_transition_px}"
        );
    }
}
