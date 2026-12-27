use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use egui::{
    Color32, ColorImage, CornerRadius, Id, Pos2, Rect, Sense, Stroke, TextureHandle,
    TextureOptions, Vec2,
};

/// Monochrome vector icons rasterized cleanly via `resvg` at exact monitor DPI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    SidebarLeft,
    FolderOpen,
    ChevronLeft,
    ChevronRight,
    GripDots,
    Info,
    Fullscreen,
    ExitFullscreen,
    MoreHorizontal,
    Play,
    Pause,
    StepBack,
    StepForward,
    Minus,
    Plus,
    Folder,
    TreeExpanded,
    TreeCollapsed,
    Search,
    Close,
    ExpandAll,
    CollapseAll,
    ArrowUp,
    ArrowDown,
    Copy,
    Check,
    Crop,
    Censor,
    RotateLeft,
    RotateRight,
    FlipHorizontal,
    FlipVertical,
    Resize,
    Save,
    Swap,
    Sliders,
    Printer,
    Edit,
    Volume,
    VolumeMuted,
    Repeat,
    QrCode,
    Refresh,
    ExternalLink,
    Settings,
}

const ELEVATED_BG: Color32 = Color32::from_rgb(35, 38, 46);
const ACTIVE_PILL_BG: Color32 = Color32::from_rgb(50, 55, 67);
const BORDER_STRONG: Color32 = Color32::from_rgb(64, 70, 84);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(232, 236, 244);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 162, 178);
const ACCENT: Color32 = Color32::from_rgb(120, 172, 232);

#[derive(Default)]
struct IconTextureCache {
    textures: HashMap<(Icon, u32), TextureHandle>,
}

fn icon_svg(icon: Icon) -> &'static str {
    match icon {
        Icon::SidebarLeft => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2.5"/><line x1="9" y1="4" x2="9" y2="20"/><line x1="5.5" y1="9" x2="6.5" y2="9"/><line x1="5.5" y1="13" x2="6.5" y2="13"/></svg>"##
        }
        Icon::FolderOpen => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4.2l1.8 2.2H19a2 2 0 0 1 2 2v1"/><path d="M3.5 10.5h15.2a1.8 1.8 0 0 1 1.75 2.24l-1.35 5.4A2 2 0 0 1 17.16 19H5a2 2 0 0 1-2-2V7z"/></svg>"##
        }
        Icon::ChevronLeft => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 6 9 12 15 18"/></svg>"##
        }
        Icon::ChevronRight => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 6 15 12 9 18"/></svg>"##
        }
        Icon::GripDots => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><circle cx="9" cy="6.5" r="1.5"/><circle cx="15" cy="6.5" r="1.5"/><circle cx="9" cy="12" r="1.5"/><circle cx="15" cy="12" r="1.5"/><circle cx="9" cy="17.5" r="1.5"/><circle cx="15" cy="17.5" r="1.5"/></svg>"##
        }
        Icon::Info => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><line x1="12" y1="11" x2="12" y2="16"/><circle cx="12" cy="7.75" r="0.9" fill="#ffffff" stroke="none"/></svg>"##
        }
        Icon::Fullscreen => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 9 4 4 9 4"/><polyline points="15 4 20 4 20 9"/><polyline points="20 15 20 20 15 20"/><polyline points="9 20 4 20 4 15"/></svg>"##
        }
        Icon::ExitFullscreen => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 4 9 9 4 9"/><polyline points="15 4 15 9 20 9"/><polyline points="20 15 15 15 15 20"/><polyline points="4 15 9 15 9 20"/></svg>"##
        }
        Icon::MoreHorizontal => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><circle cx="6" cy="12" r="1.75"/><circle cx="12" cy="12" r="1.75"/><circle cx="18" cy="12" r="1.75"/></svg>"##
        }
        Icon::Play => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><polygon points="7,5 19,12 7,19"/></svg>"##
        }
        Icon::Pause => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><rect x="6.5" y="5" width="3.8" height="14" rx="1"/><rect x="13.7" y="5" width="3.8" height="14" rx="1"/></svg>"##
        }
        Icon::StepBack => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><rect x="5" y="5.5" width="2.4" height="13" rx="0.8"/><polygon points="18.5,5.5 9.5,12 18.5,18.5"/></svg>"##
        }
        Icon::StepForward => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><polygon points="5.5,5.5 14.5,12 5.5,18.5"/><rect x="16.6" y="5.5" width="2.4" height="13" rx="0.8"/></svg>"##
        }
        Icon::Minus => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"><line x1="5" y1="12" x2="19" y2="12"/></svg>"##
        }
        Icon::Plus => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>"##
        }
        Icon::Folder => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6.5A1.5 1.5 0 0 1 4.5 5h4.6l2 2.2H19.5A1.5 1.5 0 0 1 21 8.7v8.8a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5V6.5z"/></svg>"##
        }
        Icon::TreeExpanded => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>"##
        }
        Icon::TreeCollapsed => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 6 15 12 9 18"/></svg>"##
        }
        Icon::Search => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="10.5" cy="10.5" r="6.5"/><line x1="15.3" y1="15.3" x2="20.5" y2="20.5"/></svg>"##
        }
        Icon::Close => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.95" stroke-linecap="round"><line x1="6" y1="6" x2="18" y2="18"/><line x1="18" y1="6" x2="6" y2="18"/></svg>"##
        }
        Icon::ExpandAll => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polyline points="7 9 12 4 17 9"/><polyline points="7 15 12 20 17 15"/></svg>"##
        }
        Icon::CollapseAll => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polyline points="7 5 12 9.5 17 5"/><line x1="5" y1="12" x2="19" y2="12"/><polyline points="7 19 12 14.5 17 19"/></svg>"##
        }
        Icon::ArrowUp => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="19" x2="12" y2="5"/><polyline points="6 11 12 5 18 11"/></svg>"##
        }
        Icon::ArrowDown => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="5" x2="12" y2="19"/><polyline points="6 13 12 19 18 13"/></svg>"##
        }
        Icon::Copy => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M5.5 15.5H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h8.5a2 2 0 0 1 2 2v.5"/></svg>"##
        }
        Icon::Check => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="5 12.5 9.8 17.2 19 7.2"/></svg>"##
        }
        Icon::Crop => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 3v12.5A2 2 0 0 0 8.5 17.5H21"/><path d="M3 6.5h12.5A2 2 0 0 1 17.5 8.5V21"/></svg>"##
        }
        Icon::Censor => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="2.5"/><rect x="7" y="7" width="4.5" height="4.5" fill="#ffffff" stroke="none"/><rect x="12.5" y="12.5" width="4.5" height="4.5" fill="#ffffff" stroke="none"/></svg>"##
        }
        Icon::RotateLeft => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 9.5A8 8 0 1 1 6.2 16"/><polyline points="4 5 4.5 9.8 9.2 9.2"/></svg>"##
        }
        Icon::RotateRight => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M19.5 9.5A8 8 0 1 0 17.8 16"/><polyline points="20 5 19.5 9.8 14.8 9.2"/></svg>"##
        }
        Icon::FlipHorizontal => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="4" x2="12" y2="20"/><polygon points="4 7 9.5 12 4 17"/><polygon points="20 7 14.5 12 20 17"/></svg>"##
        }
        Icon::FlipVertical => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="12" x2="20" y2="12"/><polygon points="7 4 12 9.5 17 4"/><polygon points="7 20 12 14.5 17 20"/></svg>"##
        }
        Icon::Resize => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 4 20 4 20 9"/><line x1="13.5" y1="10.5" x2="20" y2="4"/><polyline points="9 20 4 20 4 15"/><line x1="10.5" y1="13.5" x2="4" y2="20"/></svg>"##
        }
        Icon::Save => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M5 4h11.5L20 7.5V19a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 19V5.5A1.5 1.5 0 0 1 5 4z"/><path d="M8 4v5h7V4"/><rect x="7.5" y="13.5" width="9" height="7"/></svg>"##
        }
        Icon::Swap => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polyline points="7 8 4 5 7 2"/><line x1="4" y1="5" x2="19" y2="5"/><polyline points="17 16 20 19 17 22"/><line x1="20" y1="19" x2="5" y2="19"/></svg>"##
        }
        Icon::Sliders => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="6" x2="7.5" y2="6"/><line x1="12.5" y1="6" x2="20" y2="6"/><circle cx="10" cy="6" r="2.2"/><line x1="4" y1="12" x2="13.5" y2="12"/><line x1="18.5" y1="12" x2="20" y2="12"/><circle cx="16" cy="12" r="2.2"/><line x1="4" y1="18" x2="5.5" y2="18"/><line x1="10.5" y1="18" x2="20" y2="18"/><circle cx="8" cy="18" r="2.2"/></svg>"##
        }
        Icon::Printer => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M7 9V4h10v5"/><path d="M6 17H4.5A1.5 1.5 0 0 1 3 15.5v-5A1.5 1.5 0 0 1 4.5 9h15a1.5 1.5 0 0 1 1.5 1.5v5a1.5 1.5 0 0 1-1.5 1.5H18"/><rect x="7" y="14" width="10" height="6" rx="1"/><circle cx="17.5" cy="12" r="0.8" fill="#ffffff" stroke="none"/></svg>"##
        }
        Icon::Edit => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9"/><path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4L16.5 3.5z"/></svg>"##
        }
        Icon::Volume => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polygon points="4 9 8.5 9 13.5 5 13.5 19 8.5 15 4 15"/><path d="M16.5 9.2a4.2 4.2 0 0 1 0 5.6"/><path d="M19 6.8a7.4 7.4 0 0 1 0 10.4"/></svg>"##
        }
        Icon::VolumeMuted => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polygon points="4 9 8.5 9 13.5 5 13.5 19 8.5 15 4 15"/><line x1="16.5" y1="9.5" x2="21" y2="14.5"/><line x1="21" y1="9.5" x2="16.5" y2="14.5"/></svg>"##
        }
        Icon::Repeat => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polyline points="17 3 20 6 17 9"/><path d="M4 11V9a3 3 0 0 1 3-3h13"/><polyline points="7 21 4 18 7 15"/><path d="M20 13v2a3 3 0 0 1-3 3H4"/></svg>"##
        }
        Icon::QrCode => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><rect x="14" y="14" width="2.2" height="2.2" fill="#ffffff" stroke="none"/><rect x="18" y="14" width="2.2" height="2.2" fill="#ffffff" stroke="none"/><rect x="14" y="18" width="2.2" height="2.2" fill="#ffffff" stroke="none"/><rect x="18" y="18" width="2.2" height="2.2" fill="#ffffff" stroke="none"/></svg>"##
        }
        Icon::Refresh => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M20 11a8 8 0 1 0-2.1 5.4"/><polyline points="20 5 20 11 14 11"/></svg>"##
        }
        Icon::ExternalLink => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M14 5h5v5"/><line x1="10" y1="14" x2="19" y2="5"/><path d="M19 13v4a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h4"/></svg>"##
        }
        Icon::Settings => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.08a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h.08a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.08a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"##
        }
    }
}

fn rasterize_icon(icon: Icon, px_size: u32) -> ColorImage {
    let svg = icon_svg(icon);
    let opt = resvg::usvg::Options::default();
    let resolvers = resvg::usvg::Resolvers::default();
    if let Ok(tree) = resvg::usvg::Tree::from_str(svg, &opt, &resolvers)
        && let Some(mut pixmap) = resvg::tiny_skia::Pixmap::new(px_size, px_size)
    {
        let svg_size = tree.size();
        let sx = px_size as f32 / svg_size.width().max(1.0);
        let sy = px_size as f32 / svg_size.height().max(1.0);
        let scale = sx.min(sy);
        let tx = (px_size as f32 - svg_size.width() * scale) * 0.5;
        let ty = (px_size as f32 - svg_size.height() * scale) * 0.5;
        let transform =
            resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        // tiny_skia outputs premultiplied RGBA; match egui's premultiplied alpha expectation.
        return ColorImage::from_rgba_premultiplied(
            [px_size as usize, px_size as usize],
            pixmap.data(),
        );
    }
    ColorImage::new(
        [px_size as usize, px_size as usize],
        vec![Color32::TRANSPARENT; (px_size * px_size) as usize],
    )
}

fn get_or_load_icon_texture(ctx: &egui::Context, icon: Icon, px_size: u32) -> TextureHandle {
    let cache_id = Id::unique("quicklime_icon_texture_cache");
    let cache: Arc<Mutex<IconTextureCache>> = ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Arc<Mutex<IconTextureCache>>>(cache_id)
            .clone()
    });

    if let Some(existing) = cache
        .lock()
        .expect("icon cache lock poisoned")
        .textures
        .get(&(icon, px_size))
    {
        return existing.clone();
    }

    let image = rasterize_icon(icon, px_size);
    let handle = ctx.load_texture(
        format!("ql_icon_{icon:?}_{px_size}"),
        image,
        TextureOptions::LINEAR,
    );
    cache
        .lock()
        .expect("icon cache lock poisoned")
        .textures
        .insert((icon, px_size), handle.clone());
    handle
}

/// Renders a monochrome SVG `icon` centered inside `rect` tinted with `color`.
pub fn draw_icon(ui: &egui::Ui, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height()).max(1.0);
    let px = (side * ui.ctx().pixels_per_point())
        .round()
        .clamp(12.0, 64.0) as u32;
    let tex = get_or_load_icon_texture(ui.ctx(), icon, px);
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(side));
    ui.painter().image(
        tex.id(),
        icon_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        color,
    );
}

/// Renders a crisp icon-only button using Quicklime's restrained neutral darkroom chrome.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    size: Vec2,
    selected: bool,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);

    if ui.is_rect_visible(rect) {
        let (bg, border, fg) = button_colors(&resp, selected, enabled);
        let painter = ui.painter();
        if bg != Color32::TRANSPARENT || border != Stroke::NONE {
            painter.rect(
                rect,
                CornerRadius::same(6),
                bg,
                border,
                egui::StrokeKind::Inside,
            );
        }
        if enabled && resp.has_focus() {
            painter.rect_stroke(
                rect.shrink(0.5),
                CornerRadius::same(6),
                Stroke::new(1.5, ACCENT),
                egui::StrokeKind::Inside,
            );
        }

        let glyph_side = (size.x.min(size.y) * 0.60).round().max(13.0);
        let glyph_rect = Rect::from_center_size(rect.center(), Vec2::splat(glyph_side));
        draw_icon(ui, glyph_rect, icon, fg);
    }

    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Renders a compact pill button containing an icon and an optional text label.
pub fn pill_toggle_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: Option<&str>,
    height: f32,
    selected: bool,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    pill_button_impl(ui, icon, label, false, height, selected, enabled, tooltip)
}

/// Renders a compact pill button with a leading icon, optional text label, and dropdown chevron.
pub fn pill_dropdown_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: Option<&str>,
    height: f32,
    selected: bool,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    pill_button_impl(ui, icon, label, true, height, selected, enabled, tooltip)
}

#[allow(clippy::too_many_arguments)]
fn pill_button_impl(
    ui: &mut egui::Ui,
    icon: Icon,
    label: Option<&str>,
    trailing_chevron: bool,
    height: f32,
    selected: bool,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    let Some(text) = label else {
        return icon_button(ui, icon, Vec2::splat(height), selected, enabled, tooltip);
    };

    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_id, Color32::PLACEHOLDER);
    let icon_side = 15.0;
    let chevron_side = 11.0;
    let pad_left = 9.0;
    let pad_right = if trailing_chevron { 7.0 } else { 9.0 };
    let icon_gap = 6.0;
    let chevron_extra = if trailing_chevron {
        3.0 + chevron_side
    } else {
        0.0
    };
    let width =
        (pad_left + icon_side + icon_gap + galley.size().x + chevron_extra + pad_right).ceil();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);

    if ui.is_rect_visible(rect) {
        let (bg, border, fg) = button_colors(&resp, selected, enabled);
        let painter = ui.painter();
        if bg != Color32::TRANSPARENT || border != Stroke::NONE {
            painter.rect(
                rect,
                CornerRadius::same(6),
                bg,
                border,
                egui::StrokeKind::Inside,
            );
        }
        if enabled && resp.has_focus() {
            painter.rect_stroke(
                rect.shrink(0.5),
                CornerRadius::same(6),
                Stroke::new(1.5, ACCENT),
                egui::StrokeKind::Inside,
            );
        }

        let icon_center = Pos2::new(rect.min.x + pad_left + icon_side * 0.5, rect.center().y);
        draw_icon(
            ui,
            Rect::from_center_size(icon_center, Vec2::splat(icon_side)),
            icon,
            fg,
        );
        let text_pos = Pos2::new(
            rect.min.x + pad_left + icon_side + icon_gap,
            rect.center().y - galley.size().y * 0.5,
        );
        let text_fg = if !enabled || selected || resp.hovered() {
            fg
        } else {
            TEXT_PRIMARY
        };
        painter.galley(text_pos, galley, text_fg);
        if trailing_chevron {
            let chevron_center =
                Pos2::new(rect.max.x - pad_right - chevron_side * 0.5, rect.center().y);
            let chevron_fg = if selected || !enabled {
                fg
            } else {
                fg.gamma_multiply(0.8)
            };
            draw_icon(
                ui,
                Rect::from_center_size(chevron_center, Vec2::splat(chevron_side)),
                Icon::TreeExpanded,
                chevron_fg,
            );
        }
    }

    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

fn button_colors(
    resp: &egui::Response,
    selected: bool,
    enabled: bool,
) -> (Color32, Stroke, Color32) {
    if !enabled {
        let muted = TEXT_SECONDARY.gamma_multiply(0.35);
        return (Color32::TRANSPARENT, Stroke::NONE, muted);
    }
    if selected {
        let bg = if resp.hovered() {
            Color32::from_rgb(58, 64, 78)
        } else {
            ACTIVE_PILL_BG
        };
        return (bg, Stroke::new(1.0, BORDER_STRONG), Color32::WHITE);
    }
    if resp.is_pointer_button_down_on() {
        return (
            ACTIVE_PILL_BG,
            Stroke::new(1.0, BORDER_STRONG),
            Color32::WHITE,
        );
    }
    if resp.hovered() {
        return (
            ELEVATED_BG,
            Stroke::new(1.0, BORDER_STRONG.gamma_multiply(0.7)),
            TEXT_PRIMARY,
        );
    }
    (Color32::TRANSPARENT, Stroke::NONE, TEXT_SECONDARY)
}
