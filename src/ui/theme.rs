use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle, Vec2,
};

// Layered darkroom surface & text palette.
pub(super) const CHROME_BG: Color32 = Color32::from_rgb(26, 28, 33);
pub(super) const WELL_BG: Color32 = Color32::from_rgb(18, 20, 24);
pub(super) const ELEVATED_BG: Color32 = Color32::from_rgb(35, 38, 46);
pub(super) const ELEVATED_HOVER_BG: Color32 = Color32::from_rgb(45, 49, 59);
pub(super) const ACTIVE_PILL_BG: Color32 = Color32::from_rgb(50, 55, 67);
pub(super) const POPUP_BG: Color32 = Color32::from_rgb(30, 33, 40);
pub(super) const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 46, 56);
pub(super) const BORDER_STRONG: Color32 = Color32::from_rgb(64, 70, 84);
pub(super) const TEXT_PRIMARY: Color32 = Color32::from_rgb(232, 236, 244);
pub(super) const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 162, 178);
pub(super) const TEXT_MUTED: Color32 = Color32::from_rgb(104, 111, 126);
pub(super) const ACCENT: Color32 = Color32::from_rgb(120, 172, 232);
pub(super) const MENU_WIDTH: f32 = 240.0;

/// Preloaded secondary system fonts (`seguisym`, `consola`, CJK) fetched off the startup path.
pub struct LoadedFallbackFonts {
    symbols: Option<Vec<u8>>,
    monospace: Option<Vec<u8>>,
    cjk: Option<Vec<u8>>,
}

static PRIMARY_FONT_DATA: OnceLock<Option<Arc<FontData>>> = OnceLock::new();

/// Configures Quicklime's dark, low-glare desktop theme and all fonts synchronously.
#[cfg_attr(not(test), allow(dead_code))]
pub fn apply_theme(ctx: &egui::Context) {
    apply_visual_theme(ctx);
    configure_fonts(ctx);
}

/// Applies the visual theme and only the primary UI font so startup skips ~17 MB of fallback I/O.
pub fn apply_theme_fast(ctx: &egui::Context) {
    apply_visual_theme(ctx);
    configure_primary_fonts(ctx);
}

fn apply_visual_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = CHROME_BG;
    visuals.window_fill = POPUP_BG;
    visuals.extreme_bg_color = WELL_BG;
    visuals.faint_bg_color = ELEVATED_BG;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
    };
    visuals.window_shadow = visuals.popup_shadow;

    visuals.widgets.noninteractive.bg_fill = CHROME_BG;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = ELEVATED_BG;
    visuals.widgets.inactive.weak_bg_fill = ELEVATED_BG;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = ELEVATED_HOVER_BG;
    visuals.widgets.hovered.weak_bg_fill = ELEVATED_HOVER_BG;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = ACTIVE_PILL_BG;
    visuals.widgets.active.weak_bg_fill = ACTIVE_PILL_BG;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(120, 172, 232, 36);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);

    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(6.0, 4.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.menu_margin = Margin::same(6);
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(13.0, FontFamily::Proportional));
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(12.5, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(11.5, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(20.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(12.0, FontFamily::Monospace),
        );
    });
}

/// Reads fallback symbol, monospace, and CJK fonts from disk (safe to run off the UI thread).
pub fn load_fallback_fonts() -> LoadedFallbackFonts {
    let (_, sym_candidates, mono_candidates, cjk_candidates) = system_font_candidates();
    LoadedFallbackFonts {
        symbols: read_first_font(&sym_candidates),
        monospace: read_first_font(&mono_candidates),
        cjk: read_first_font(&cjk_candidates),
    }
}

/// Installs preloaded fallback fonts alongside the cached primary UI font on `ctx`.
pub fn install_fallback_fonts(ctx: &egui::Context, loaded: LoadedFallbackFonts) {
    let mut fonts = FontDefinitions::empty();

    let prop_data = cached_primary_font();
    let prop_key = prop_data.map(|data| {
        fonts.font_data.insert("ui_proportional".to_owned(), data);
        "ui_proportional".to_owned()
    });
    let sym_key = insert_font_bytes(&mut fonts, "ui_symbols", loaded.symbols);
    let mono_key = insert_font_bytes(&mut fonts, "ui_monospace", loaded.monospace);
    let cjk_key = insert_font_bytes(&mut fonts, "ui_cjk", loaded.cjk);

    let prop_list = fonts.families.entry(FontFamily::Proportional).or_default();
    if let Some(key) = &prop_key {
        prop_list.push(key.clone());
    } else if let Some(key) = &mono_key {
        prop_list.push(key.clone());
    }
    if let Some(key) = &sym_key {
        prop_list.push(key.clone());
    }
    if let Some(key) = &cjk_key {
        prop_list.push(key.clone());
    }

    let mono_list = fonts.families.entry(FontFamily::Monospace).or_default();
    if let Some(key) = &mono_key {
        mono_list.push(key.clone());
    } else if let Some(key) = &prop_key {
        mono_list.push(key.clone());
    }
    if let Some(key) = &sym_key {
        mono_list.push(key.clone());
    }
    if let Some(key) = &cjk_key {
        mono_list.push(key.clone());
    }

    if fonts.font_data.is_empty() {
        eprintln!("warning: no system UI fonts found");
        return;
    }

    ctx.set_fonts(fonts);
}

fn configure_primary_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    let Some(prop_data) = cached_primary_font() else {
        eprintln!("warning: no primary UI font found");
        return;
    };
    fonts
        .font_data
        .insert("ui_proportional".to_owned(), prop_data);
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .push("ui_proportional".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .push("ui_proportional".to_owned());
    ctx.set_fonts(fonts);
}

/// Loads native operating-system UI, symbol, monospace, and CJK fallback fonts into `ctx`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn configure_fonts(ctx: &egui::Context) {
    let loaded = load_fallback_fonts();
    install_fallback_fonts(ctx, loaded);
}

fn cached_primary_font() -> Option<Arc<FontData>> {
    PRIMARY_FONT_DATA
        .get_or_init(|| {
            let (prop_candidates, _, _, _) = system_font_candidates();
            read_first_font(&prop_candidates).map(|bytes| Arc::new(FontData::from_owned(bytes)))
        })
        .clone()
}

fn insert_font_bytes(
    fonts: &mut FontDefinitions,
    key: &str,
    bytes: Option<Vec<u8>>,
) -> Option<String> {
    let data = bytes?;
    fonts
        .font_data
        .insert(key.to_owned(), Arc::new(FontData::from_owned(data)));
    Some(key.to_owned())
}

fn read_first_font(candidates: &[PathBuf]) -> Option<Vec<u8>> {
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(bytes);
        }
    }
    None
}

fn system_font_candidates() -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
    if cfg!(target_os = "windows") {
        let fonts_dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Fonts");
        (
            vec![fonts_dir.join("segoeui.ttf"), fonts_dir.join("arial.ttf")],
            vec![fonts_dir.join("seguisym.ttf")],
            vec![
                fonts_dir.join("consola.ttf"),
                fonts_dir.join("lucon.ttf"),
                fonts_dir.join("cour.ttf"),
            ],
            vec![
                fonts_dir.join("YuGothR.ttc"),
                fonts_dir.join("meiryo.ttc"),
                fonts_dir.join("msgothic.ttc"),
                fonts_dir.join("msyh.ttc"),
                fonts_dir.join("malgun.ttf"),
            ],
        )
    } else {
        (
            vec![
                PathBuf::from("/System/Library/Fonts/SFNS.ttf"),
                PathBuf::from("/System/Library/Fonts/Helvetica.ttc"),
                PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
                PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf"),
            ],
            vec![],
            vec![
                PathBuf::from("/System/Library/Fonts/Menlo.ttc"),
                PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"),
                PathBuf::from("/usr/share/fonts/TTF/DejaVuSansMono.ttf"),
            ],
            vec![
                PathBuf::from("/System/Library/Fonts/Hiragino Sans GB.ttc"),
                PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
                PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
            ],
        )
    }
}
