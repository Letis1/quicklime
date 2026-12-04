use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, Margin, Stroke, Vec2,
};

/// Active section inside the collapsible right-hand inspector drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Info,
    Navigator,
    Filters,
    Archive,
}

impl DrawerTab {
    const ALL: [Self; 4] = [Self::Info, Self::Navigator, Self::Filters, Self::Archive];

    fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Navigator => "Nav",
            Self::Filters => "Filters",
            Self::Archive => "Archive",
        }
    }
}

/// High-level actions emitted by the UI chrome and handled by the application controller.
#[derive(Debug, Clone)]
pub enum UiAction {
    OpenFileDialog,
    ToggleFullscreen,
    ToggleDrawer,
    SelectDrawerTab(DrawerTab),
}

/// Ephemeral notification displayed inside the canvas without blocking input.
#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub expires_at: Instant,
}

/// UI-facing view state rendered by the non-occluding chrome.
pub struct UiState {
    pub active_path: Option<PathBuf>,
    pub fullscreen: bool,
    pub drawer_open: bool,
    pub drawer_tab: DrawerTab,
    pub zoom_percent: f32,
    pub toast: Option<Toast>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            active_path: None,
            fullscreen: false,
            drawer_open: false,
            drawer_tab: DrawerTab::Info,
            zoom_percent: 100.0,
            toast: None,
        }
    }
}

impl UiState {
    /// Displays a transient toast notification for `duration`.
    pub fn show_toast(&mut self, message: impl Into<String>, duration: Duration) {
        self.toast = Some(Toast {
            message: message.into(),
            expires_at: Instant::now() + duration,
        });
    }

    /// Clears an expired toast and returns the remaining lifetime if one is active.
    pub fn prune_toast(&mut self, now: Instant) -> Option<Duration> {
        if let Some(toast) = &self.toast {
            if now >= toast.expires_at {
                self.toast = None;
                None
            } else {
                Some(toast.expires_at.saturating_duration_since(now))
            }
        } else {
            None
        }
    }
}

/// Output collected from a single UI layout pass.
pub struct UiFrameOutput {
    /// Unobstructed logical-point rectangle reserved for the custom `wgpu` viewport.
    pub central_rect: egui::Rect,
    /// Actions triggered by toolbar, drawer, or canvas interactions.
    pub actions: Vec<UiAction>,
    /// True when the user double-clicked directly on the image viewport.
    pub canvas_double_clicked: bool,
}

/// Configures Quicklime's dark, low-glare desktop theme on `ctx`.
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(28, 30, 35);
    visuals.window_fill = Color32::from_rgb(32, 34, 40);
    visuals.extreme_bg_color = Color32::from_rgb(20, 21, 25);
    visuals.faint_bg_color = Color32::from_rgb(36, 39, 46);

    let border = Stroke::new(1.0, Color32::from_rgb(48, 52, 61));
    visuals.widgets.noninteractive.bg_stroke = border;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(205, 210, 220));
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(38, 41, 48);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(34, 37, 44);
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(52, 57, 68);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(88, 102, 130));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
    visuals.widgets.active.bg_fill = Color32::from_rgb(66, 86, 122);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(122, 152, 206));
    visuals.widgets.active.corner_radius = CornerRadius::same(4);
    visuals.selection.bg_fill = Color32::from_rgb(56, 84, 132);
    visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(140, 174, 232));

    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(6.0, 4.0);
        style.spacing.button_padding = Vec2::new(8.0, 4.0);
    });
    configure_fonts(ctx);
}

/// Loads native operating-system UI and monospace fonts into `ctx`.
pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();

    let (prop_candidates, sym_candidates, mono_candidates) = system_font_candidates();

    let prop_key = load_first_font(&mut fonts, "ui_proportional", &prop_candidates);
    let sym_key = load_first_font(&mut fonts, "ui_symbols", &sym_candidates);
    let mono_key = load_first_font(&mut fonts, "ui_monospace", &mono_candidates);

    let prop_list = fonts.families.entry(FontFamily::Proportional).or_default();
    if let Some(key) = &prop_key {
        prop_list.push(key.clone());
    } else if let Some(key) = &mono_key {
        prop_list.push(key.clone());
    }
    if let Some(key) = &sym_key {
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

    if fonts.font_data.is_empty() {
        eprintln!("warning: no system UI fonts found");
        return;
    }

    ctx.set_fonts(fonts);
}

fn load_first_font(
    fonts: &mut FontDefinitions,
    key: &str,
    candidates: &[PathBuf],
) -> Option<String> {
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
            return Some(key.to_owned());
        }
    }
    None
}

fn system_font_candidates() -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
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
        )
    }
}

/// Builds the non-occluding chrome and returns the unobstructed central viewport rect.
pub fn build_ui(ui: &mut egui::Ui, state: &UiState) -> UiFrameOutput {
    let mut actions = Vec::new();
    let panel_stroke = Stroke::new(1.0, Color32::from_rgb(44, 48, 56));

    if !state.fullscreen {
        let toolbar_frame = Frame::NONE
            .fill(Color32::from_rgb(28, 30, 35))
            .inner_margin(Margin::symmetric(8, 5))
            .stroke(panel_stroke);

        egui::Panel::top("top_toolbar")
            .exact_size(34.0)
            .frame(toolbar_frame)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    if ui
                        .button("Open")
                        .on_hover_text("Open image or archive (Ctrl+O)")
                        .clicked()
                    {
                        actions.push(UiAction::OpenFileDialog);
                    }

                    ui.separator();

                    ui.add_enabled(false, egui::Button::new("Prev"));
                    ui.add_enabled(false, egui::Button::new("Next"));

                    ui.separator();

                    ui.add_enabled(false, egui::Button::new("Fit"));
                    ui.add_enabled(false, egui::Button::new("1:1"));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button("Fullscreen")
                            .on_hover_text("Toggle fullscreen (F / F11)")
                            .clicked()
                        {
                            actions.push(UiAction::ToggleFullscreen);
                        }

                        if ui
                            .selectable_label(state.drawer_open, "Inspector")
                            .on_hover_text("Toggle side drawer (I)")
                            .clicked()
                        {
                            actions.push(UiAction::ToggleDrawer);
                        }
                    });
                });
            });

        let status_frame = Frame::NONE
            .fill(Color32::from_rgb(26, 28, 33))
            .inner_margin(Margin::symmetric(10, 4))
            .stroke(panel_stroke);

        egui::Panel::bottom("status_bar")
            .exact_size(26.0)
            .frame(status_frame)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    let file_label = state
                        .active_path
                        .as_deref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "No image open".to_owned());

                    ui.label(file_label);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(format!("{:.0}%", state.zoom_percent));
                        ui.separator();
                        ui.label("Ready");
                    });
                });
            });

        if state.drawer_open {
            let drawer_frame = Frame::NONE
                .fill(Color32::from_rgb(28, 30, 35))
                .inner_margin(Margin::same(10))
                .stroke(panel_stroke);

            egui::Panel::right("inspector_drawer")
                .resizable(true)
                .default_size(260.0)
                .size_range(200.0..=420.0)
                .frame(drawer_frame)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for tab in DrawerTab::ALL {
                            if ui
                                .selectable_label(state.drawer_tab == tab, tab.label())
                                .clicked()
                            {
                                actions.push(UiAction::SelectDrawerTab(tab));
                            }
                        }
                    });

                    ui.separator();

                    match state.drawer_tab {
                        DrawerTab::Info => {
                            ui.strong("File & EXIF");
                            ui.add_space(6.0);
                            if let Some(path) = &state.active_path {
                                ui.label(path.display().to_string());
                            } else {
                                ui.weak("Open an image or archive to inspect metadata.");
                            }
                        }
                        DrawerTab::Navigator => {
                            ui.strong("Navigator");
                            ui.add_space(6.0);
                            ui.weak("Minimap and pan overview appear when an image is loaded.");
                        }
                        DrawerTab::Filters => {
                            ui.strong("GPU Filters & Adjustments");
                            ui.add_space(6.0);
                            ui.weak("Real-time filter controls will attach here.");
                        }
                        DrawerTab::Archive => {
                            ui.strong("Archive Contents");
                            ui.add_space(6.0);
                            ui.weak("Open a ZIP, 7z, or RAR archive to browse its entries.");
                        }
                    }
                });
        }
    }

    let mut canvas_double_clicked = false;
    let central_rect = egui::CentralPanel::default()
        .frame(Frame::NONE)
        .show(ui, |ui| {
            let rect = ui.max_rect();
            let response = ui.interact(
                rect,
                ui.scope_id().with("viewport_surface"),
                egui::Sense::click(),
            );
            if response.double_clicked() {
                canvas_double_clicked = true;
            }

            if state.active_path.is_none() {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.4).max(0.0));
                        ui.heading("Quicklime");
                        ui.add_space(6.0);
                        ui.weak("Drop an image or archive here, or press Ctrl+O to open.");
                    });
                });
            }

            if let Some(toast) = &state.toast {
                let toast_pos = egui::pos2(rect.center().x, rect.bottom() - 28.0);
                egui::Area::new(ui.scope_id().with("viewport_toast"))
                    .fixed_pos(toast_pos)
                    .pivot(egui::Align2::CENTER_BOTTOM)
                    .interactable(false)
                    .show(ui.ctx(), |ui| {
                        Frame::NONE
                            .fill(Color32::from_rgba_unmultiplied(18, 20, 24, 230))
                            .stroke(Stroke::new(1.0, Color32::from_rgb(70, 76, 90)))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.label(&toast.message);
                            });
                    });
            }

            rect
        })
        .inner;

    UiFrameOutput {
        central_rect,
        actions,
        canvas_double_clicked,
    }
}
