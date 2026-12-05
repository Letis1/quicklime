use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, Vec2};

/// Monochrome vector icons rendered cleanly via `egui::Painter` at any DPI scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    SidebarLeft,
    FolderOpen,
    ChevronLeft,
    ChevronRight,
    ZoomOut,
    ZoomIn,
    ZoomShrinkToFit,
    ZoomFitWindow,
    ZoomActual,
    Smooth,
    Info,
    Fullscreen,
    Play,
    Pause,
    StepBack,
    StepForward,
    Folder,
    TreeExpanded,
    TreeCollapsed,
    Search,
    Close,
    ExpandAll,
    CollapseAll,
    Copy,
    DragOut,
    Trash,
    Undo,
    Sort,
}

/// Draws an icon button that responds to both clicks and drag gestures.
pub fn drag_icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    size: Vec2,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    icon_button_with_sense(
        ui,
        icon,
        size,
        false,
        enabled,
        Sense::click_and_drag(),
        tooltip,
    )
}

/// Renders a clickable or hover-only icon button with Quicklime's dark toolbar styling.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    size: Vec2,
    selected: bool,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    icon_button_with_sense(ui, icon, size, selected, enabled, Sense::click(), tooltip)
}

fn icon_button_with_sense(
    ui: &mut egui::Ui,
    icon: Icon,
    size: Vec2,
    selected: bool,
    enabled: bool,
    active_sense: Sense,
    tooltip: &str,
) -> egui::Response {
    let sense = if enabled {
        active_sense
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);

    if ui.is_rect_visible(rect) {
        let visuals = &ui.visuals();
        let (bg, border, fg) = if !enabled {
            let muted = visuals.text_color().gamma_multiply(0.35);
            if selected {
                (
                    visuals.selection.bg_fill.gamma_multiply(0.45),
                    Stroke::NONE,
                    muted,
                )
            } else {
                (Color32::TRANSPARENT, Stroke::NONE, muted)
            }
        } else if selected {
            let bg = if resp.hovered() {
                visuals.selection.bg_fill
            } else {
                visuals.selection.bg_fill.gamma_multiply(0.88)
            };
            (bg, visuals.selection.stroke, Color32::WHITE)
        } else if resp.is_pointer_button_down_on() {
            (
                visuals.widgets.active.bg_fill,
                visuals.widgets.active.bg_stroke,
                Color32::WHITE,
            )
        } else if resp.hovered() {
            (
                visuals.widgets.hovered.bg_fill,
                visuals.widgets.hovered.bg_stroke,
                Color32::from_rgb(235, 240, 248),
            )
        } else {
            (Color32::TRANSPARENT, Stroke::NONE, visuals.text_color())
        };

        let painter = ui.painter();
        if bg != Color32::TRANSPARENT || border != Stroke::NONE {
            painter.rect(
                rect,
                CornerRadius::same(5),
                bg,
                border,
                egui::StrokeKind::Inside,
            );
        }
        if enabled && resp.has_focus() {
            painter.rect_stroke(
                rect.shrink(0.5),
                CornerRadius::same(5),
                Stroke::new(1.5, visuals.selection.stroke.color),
                egui::StrokeKind::Inside,
            );
        }

        let glyph_side = (size.x.min(size.y) * 0.62).round().max(12.0);
        let glyph_rect = Rect::from_center_size(rect.center(), Vec2::splat(glyph_side));
        draw_icon(painter, glyph_rect, icon, fg);
    }

    resp.on_hover_text(tooltip)
}

/// Draws `icon` centered inside `rect` with `color`.
pub fn draw_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let stroke_w = (side * 0.095).clamp(1.2, 2.0);
    let stroke = Stroke::new(stroke_w, color);

    let p = |x: f32, y: f32| Pos2::new(sq.min.x + x * side, sq.min.y + y * side);

    match icon {
        Icon::SidebarLeft => {
            painter.rect_stroke(
                Rect::from_min_max(p(0.12, 0.16), p(0.88, 0.84)),
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p(0.38, 0.16), p(0.38, 0.84)], stroke);
            let thin = Stroke::new((stroke_w * 0.85).max(1.0), color);
            painter.line_segment([p(0.20, 0.36), p(0.30, 0.36)], thin);
            painter.line_segment([p(0.20, 0.54), p(0.30, 0.54)], thin);
        }
        Icon::FolderOpen | Icon::Folder => {
            painter.add(Shape::closed_line(
                vec![
                    p(0.12, 0.24),
                    p(0.42, 0.24),
                    p(0.50, 0.34),
                    p(0.88, 0.34),
                    p(0.88, 0.78),
                    p(0.12, 0.78),
                ],
                stroke,
            ));
        }
        Icon::ChevronLeft => {
            painter.add(Shape::line(
                vec![p(0.62, 0.22), p(0.34, 0.50), p(0.62, 0.78)],
                stroke,
            ));
        }
        Icon::ChevronRight => {
            painter.add(Shape::line(
                vec![p(0.38, 0.22), p(0.66, 0.50), p(0.38, 0.78)],
                stroke,
            ));
        }
        Icon::ZoomOut => {
            painter.circle_stroke(p(0.43, 0.43), side * 0.26, stroke);
            painter.line_segment([p(0.62, 0.62), p(0.86, 0.86)], stroke);
            painter.line_segment([p(0.31, 0.43), p(0.55, 0.43)], stroke);
        }
        Icon::ZoomIn => {
            painter.circle_stroke(p(0.43, 0.43), side * 0.26, stroke);
            painter.line_segment([p(0.62, 0.62), p(0.86, 0.86)], stroke);
            painter.line_segment([p(0.31, 0.43), p(0.55, 0.43)], stroke);
            painter.line_segment([p(0.43, 0.31), p(0.43, 0.55)], stroke);
        }
        Icon::ZoomShrinkToFit => {
            // Four corner brackets framing a centered aspect square (shrink large images into frame).
            painter.add(Shape::line(
                vec![p(0.14, 0.34), p(0.14, 0.14), p(0.34, 0.14)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.66, 0.14), p(0.86, 0.14), p(0.86, 0.34)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.86, 0.66), p(0.86, 0.86), p(0.66, 0.86)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.34, 0.86), p(0.14, 0.86), p(0.14, 0.66)],
                stroke,
            ));
            painter.rect_stroke(
                Rect::from_min_max(p(0.34, 0.34), p(0.66, 0.66)),
                CornerRadius::same(1),
                Stroke::new((stroke_w * 0.85).max(1.0), color),
                egui::StrokeKind::Middle,
            );
        }
        Icon::ZoomFitWindow => {
            // Diagonal expand arrows into the four viewport corners (scale up & down to fill window).
            painter.add(Shape::line(
                vec![p(0.16, 0.36), p(0.16, 0.16), p(0.36, 0.16)],
                stroke,
            ));
            painter.line_segment([p(0.16, 0.16), p(0.40, 0.40)], stroke);
            painter.add(Shape::line(
                vec![p(0.64, 0.16), p(0.84, 0.16), p(0.84, 0.36)],
                stroke,
            ));
            painter.line_segment([p(0.84, 0.16), p(0.60, 0.40)], stroke);
            painter.add(Shape::line(
                vec![p(0.84, 0.64), p(0.84, 0.84), p(0.64, 0.84)],
                stroke,
            ));
            painter.line_segment([p(0.84, 0.84), p(0.60, 0.60)], stroke);
            painter.add(Shape::line(
                vec![p(0.36, 0.84), p(0.16, 0.84), p(0.16, 0.64)],
                stroke,
            ));
            painter.line_segment([p(0.16, 0.84), p(0.40, 0.60)], stroke);
        }
        Icon::ZoomActual => {
            // Crisp "1:1" vector strokes.
            painter.line_segment([p(0.24, 0.24), p(0.24, 0.76)], stroke);
            painter.line_segment([p(0.14, 0.33), p(0.24, 0.24)], stroke);

            let dot_r = (side * 0.065).max(1.0);
            painter.circle_filled(p(0.49, 0.37), dot_r, color);
            painter.circle_filled(p(0.49, 0.63), dot_r, color);

            painter.line_segment([p(0.76, 0.24), p(0.76, 0.76)], stroke);
            painter.line_segment([p(0.66, 0.33), p(0.76, 0.24)], stroke);
        }
        Icon::Smooth => {
            // Smooth S-curve spline with control endpoints representing anti-aliased filtering.
            painter.add(Shape::line(
                vec![
                    p(0.16, 0.76),
                    p(0.28, 0.75),
                    p(0.42, 0.60),
                    p(0.58, 0.40),
                    p(0.72, 0.25),
                    p(0.84, 0.24),
                ],
                stroke,
            ));
            let dot_r = (side * 0.065).max(1.0);
            painter.circle_filled(p(0.26, 0.30), dot_r, color);
            painter.circle_filled(p(0.74, 0.70), dot_r, color);
        }
        Icon::Info => {
            painter.circle_stroke(p(0.50, 0.50), side * 0.37, stroke);
            painter.circle_filled(p(0.50, 0.32), (side * 0.065).max(1.0), color);
            painter.line_segment([p(0.50, 0.45), p(0.50, 0.70)], stroke);
        }
        Icon::Fullscreen => {
            painter.add(Shape::line(
                vec![p(0.16, 0.38), p(0.16, 0.16), p(0.38, 0.16)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.62, 0.16), p(0.84, 0.16), p(0.84, 0.38)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.84, 0.62), p(0.84, 0.84), p(0.62, 0.84)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.38, 0.84), p(0.16, 0.84), p(0.16, 0.62)],
                stroke,
            ));
        }
        Icon::Play => {
            painter.add(Shape::convex_polygon(
                vec![p(0.30, 0.20), p(0.80, 0.50), p(0.30, 0.80)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Pause => {
            painter.rect_filled(
                Rect::from_min_max(p(0.26, 0.22), p(0.42, 0.78)),
                CornerRadius::same(1),
                color,
            );
            painter.rect_filled(
                Rect::from_min_max(p(0.58, 0.22), p(0.74, 0.78)),
                CornerRadius::same(1),
                color,
            );
        }
        Icon::StepBack => {
            painter.rect_filled(
                Rect::from_min_max(p(0.22, 0.24), p(0.32, 0.76)),
                CornerRadius::same(1),
                color,
            );
            painter.add(Shape::convex_polygon(
                vec![p(0.76, 0.24), p(0.38, 0.50), p(0.76, 0.76)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::StepForward => {
            painter.add(Shape::convex_polygon(
                vec![p(0.24, 0.24), p(0.62, 0.50), p(0.24, 0.76)],
                color,
                Stroke::NONE,
            ));
            painter.rect_filled(
                Rect::from_min_max(p(0.68, 0.24), p(0.78, 0.76)),
                CornerRadius::same(1),
                color,
            );
        }
        Icon::TreeExpanded => {
            painter.add(Shape::convex_polygon(
                vec![p(0.22, 0.34), p(0.78, 0.34), p(0.50, 0.70)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::TreeCollapsed => {
            painter.add(Shape::convex_polygon(
                vec![p(0.34, 0.22), p(0.70, 0.50), p(0.34, 0.78)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Search => {
            painter.circle_stroke(p(0.43, 0.43), side * 0.24, stroke);
            painter.line_segment([p(0.60, 0.60), p(0.84, 0.84)], stroke);
        }
        Icon::Close => {
            painter.line_segment([p(0.24, 0.24), p(0.76, 0.76)], stroke);
            painter.line_segment([p(0.76, 0.24), p(0.24, 0.76)], stroke);
        }
        Icon::ExpandAll => {
            painter.add(Shape::line(
                vec![p(0.24, 0.40), p(0.50, 0.16), p(0.76, 0.40)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.24, 0.60), p(0.50, 0.84), p(0.76, 0.60)],
                stroke,
            ));
        }
        Icon::CollapseAll => {
            painter.add(Shape::line(
                vec![p(0.24, 0.16), p(0.50, 0.38), p(0.76, 0.16)],
                stroke,
            ));
            painter.line_segment([p(0.20, 0.50), p(0.80, 0.50)], stroke);
            painter.add(Shape::line(
                vec![p(0.24, 0.84), p(0.50, 0.62), p(0.76, 0.84)],
                stroke,
            ));
        }
        Icon::Copy => {
            painter.add(Shape::line(
                vec![
                    p(0.20, 0.34),
                    p(0.64, 0.34),
                    p(0.64, 0.82),
                    p(0.20, 0.82),
                    p(0.20, 0.34),
                ],
                stroke,
            ));
            painter.add(Shape::line(
                vec![
                    p(0.36, 0.34),
                    p(0.36, 0.20),
                    p(0.80, 0.20),
                    p(0.80, 0.68),
                    p(0.64, 0.68),
                ],
                stroke,
            ));
        }
        Icon::DragOut => {
            painter.add(Shape::line(
                vec![
                    p(0.52, 0.32),
                    p(0.20, 0.32),
                    p(0.20, 0.82),
                    p(0.70, 0.82),
                    p(0.70, 0.50),
                ],
                stroke,
            ));
            painter.line_segment([p(0.46, 0.56), p(0.82, 0.20)], stroke);
            painter.add(Shape::line(
                vec![p(0.60, 0.20), p(0.82, 0.20), p(0.82, 0.42)],
                stroke,
            ));
        }
        Icon::Trash => {
            painter.line_segment([p(0.18, 0.26), p(0.82, 0.26)], stroke);
            painter.add(Shape::line(
                vec![p(0.38, 0.26), p(0.38, 0.16), p(0.62, 0.16), p(0.62, 0.26)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.26, 0.26), p(0.30, 0.84), p(0.70, 0.84), p(0.74, 0.26)],
                stroke,
            ));
            let thin = Stroke::new((stroke_w * 0.85).max(1.0), color);
            painter.line_segment([p(0.43, 0.40), p(0.44, 0.70)], thin);
            painter.line_segment([p(0.57, 0.40), p(0.56, 0.70)], thin);
        }
        Icon::Undo => {
            painter.add(Shape::line(
                vec![
                    p(0.22, 0.40),
                    p(0.56, 0.40),
                    p(0.72, 0.45),
                    p(0.80, 0.58),
                    p(0.75, 0.72),
                    p(0.60, 0.78),
                    p(0.28, 0.78),
                ],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p(0.38, 0.22), p(0.18, 0.40), p(0.38, 0.58)],
                stroke,
            ));
        }
        Icon::Sort => {
            painter.line_segment([p(0.16, 0.28), p(0.84, 0.28)], stroke);
            painter.line_segment([p(0.16, 0.50), p(0.64, 0.50)], stroke);
            painter.line_segment([p(0.16, 0.72), p(0.44, 0.72)], stroke);
        }
    }
}
