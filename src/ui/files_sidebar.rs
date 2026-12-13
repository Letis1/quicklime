use std::collections::{HashMap, HashSet};
use std::path::Path;

use egui::{Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2};

use super::icons::{Icon, draw_icon, icon_button};
use super::info_panel::format_file_size;
use super::state::{FileTreeNode, UiAction, UiState};
use super::theme::{
    ACCENT, BORDER_SUBTLE, ELEVATED_BG, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::source::EntrySummary;

pub(super) fn build_files_sidebar(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
    state.ensure_file_tree_ready();
    let header_btn = Vec2::splat(22.0);
    let needle = state.file_filter.trim().to_ascii_lowercase();
    let total_entries = state.entries.len();
    let has_folders = state
        .file_tree
        .iter()
        .any(|n| matches!(n, FileTreeNode::Folder { .. }));

    let header_title = state
        .source_label
        .as_deref()
        .and_then(|s| Path::new(s).file_name().and_then(|n| n.to_str()))
        .filter(|s| !s.is_empty())
        .unwrap_or("Files")
        .to_owned();

    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icon_button(
                ui,
                Icon::Close,
                header_btn,
                false,
                true,
                "Close Files sidebar (B)",
            )
            .clicked()
            {
                actions.push(UiAction::ToggleFilesSidebar);
            }
            if has_folders && needle.is_empty() {
                if icon_button(
                    ui,
                    Icon::CollapseAll,
                    header_btn,
                    false,
                    true,
                    "Collapse all folders",
                )
                .clicked()
                {
                    state.expanded_folders.clear();
                    state.visible_rows_dirty = true;
                    state.expand_ancestors_of(state.entry_index);
                }
                if icon_button(
                    ui,
                    Icon::ExpandAll,
                    header_btn,
                    false,
                    true,
                    "Expand all folders",
                )
                .clicked()
                {
                    for node in &state.file_tree {
                        if let FileTreeNode::Folder { path, .. } = node {
                            state.expanded_folders.insert(path.clone());
                        }
                    }
                    state.visible_rows_dirty = true;
                }
            }

            if total_entries > 0 || state.source_label.is_some() {
                let count_tag = match state.archive_format {
                    Some(fmt) => format!("{fmt} · {total_entries}"),
                    None => format!("{total_entries}"),
                };
                ui.label(egui::RichText::new(count_tag).small().color(TEXT_MUTED));
            }

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let title_resp = ui.add(
                    egui::Label::new(
                        egui::RichText::new(header_title)
                            .strong()
                            .color(TEXT_PRIMARY),
                    )
                    .truncate()
                    .selectable(false),
                );
                if let Some(full_src) = &state.source_label {
                    title_resp.on_hover_text(full_src);
                }
            });
        });
    });
    ui.separator();
    ui.add_space(6.0);

    if state.entries.is_empty() && state.source_label.is_none() {
        return;
    }

    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                const SEARCH_GAP: f32 = 6.0;
                const CLEAR_BTN_SIZE: f32 = 18.0;

                ui.spacing_mut().item_spacing.x = SEARCH_GAP;
                let (search_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                draw_icon(ui, search_rect, Icon::Search, TEXT_MUTED);

                let has_filter = !state.file_filter.is_empty();
                let clear_reserve = if has_filter {
                    CLEAR_BTN_SIZE + SEARCH_GAP
                } else {
                    0.0
                };
                let edit_width = (ui.available_width() - clear_reserve).max(0.0);
                ui.add_sized(
                    [edit_width, CLEAR_BTN_SIZE],
                    egui::TextEdit::singleline(&mut state.file_filter)
                        .desired_width(f32::INFINITY)
                        .frame(Frame::NONE)
                        .hint_text("Filter files..."),
                );
                if has_filter
                    && icon_button(
                        ui,
                        Icon::Close,
                        Vec2::splat(CLEAR_BTN_SIZE),
                        false,
                        true,
                        "Clear filter",
                    )
                    .clicked()
                {
                    state.file_filter.clear();
                }
            });
        });

    if state.can_resort {
        ui.add_space(6.0);
        let sort_w = ui.available_width();
        super::menus::build_sort_strip(ui, sort_w, state, actions);
    }

    ui.add_space(6.0);
    state.ensure_visible_rows();

    if state.visible_rows.is_empty() {
        ui.label(
            egui::RichText::new(if state.entries.is_empty() {
                "No supported images found."
            } else {
                "No matching entries."
            })
            .color(TEXT_MUTED),
        );
        return;
    }

    let mut toggle_folder: Option<String> = None;
    let row_height = 24.0;

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let max_row_width = ui.available_width();
        egui::ScrollArea::vertical()
            .id_salt("files_tree_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, row_height, state.visible_rows.len(), |ui, row_range| {
                let row_width = ui.available_width().min(max_row_width);

                for row in row_range {
                    let node_idx = state.visible_rows[row];
                    match &state.file_tree[node_idx] {
                        FileTreeNode::Folder {
                            path,
                            name,
                            depth,
                            image_count,
                            ..
                        } => {
                            let is_expanded =
                                !needle.is_empty() || state.expanded_folders.contains(path);
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(row_width, row_height),
                                Sense::click(),
                            );
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, 5.0, ELEVATED_BG);
                            }

                            let indent =
                                ((*depth as f32) * 14.0).min((rect.width() - 80.0).max(0.0));
                            let content_rect = Rect::from_min_max(
                                Pos2::new((rect.min.x + 6.0 + indent).min(rect.max.x), rect.min.y),
                                Pos2::new((rect.max.x - 6.0).max(rect.min.x), rect.max.y),
                            );
                            let count_str = format!("{image_count}");

                            let mut row_ui =
                                ui.new_child(egui::UiBuilder::new().max_rect(content_rect));
                            row_ui.shrink_clip_rect(content_rect);
                            row_ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    let (chev_rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                                    draw_icon(
                                        ui,
                                        chev_rect,
                                        if is_expanded {
                                            Icon::TreeExpanded
                                        } else {
                                            Icon::TreeCollapsed
                                        },
                                        TEXT_MUTED,
                                    );

                                    let (folder_rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    draw_icon(ui, folder_rect, Icon::Folder, TEXT_SECONDARY);

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(&count_str)
                                                    .small()
                                                    .color(TEXT_MUTED),
                                            );
                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(name)
                                                                .strong()
                                                                .color(TEXT_PRIMARY),
                                                        )
                                                        .truncate()
                                                        .selectable(false),
                                                    );
                                                },
                                            );
                                        },
                                    );
                                },
                            );

                            let resp = resp.on_hover_text(format!("{path} ({image_count} images)"));
                            if resp.clicked() && needle.is_empty() {
                                toggle_folder = Some(path.clone());
                            }
                        }
                        FileTreeNode::File {
                            entry_index,
                            name,
                            depth,
                            ..
                        } => {
                            let entry = &state.entries[*entry_index];
                            let selected = *entry_index == state.entry_index;
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(row_width, row_height),
                                Sense::click(),
                            );
                            if selected {
                                ui.painter().rect_filled(rect, 5.0, ELEVATED_BG);
                                let bar = Rect::from_min_size(
                                    Pos2::new(rect.min.x + 2.0, rect.min.y + 4.0),
                                    Vec2::new(3.0, rect.height() - 8.0),
                                );
                                ui.painter().rect_filled(bar, 1.5, ACCENT);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    5.0,
                                    ELEVATED_BG.gamma_multiply(0.75),
                                );
                            }

                            let indent =
                                ((*depth as f32) * 14.0).min((rect.width() - 80.0).max(0.0));
                            let text_rect = Rect::from_min_max(
                                Pos2::new((rect.min.x + 10.0 + indent).min(rect.max.x), rect.min.y),
                                Pos2::new((rect.max.x - 6.0).max(rect.min.x), rect.max.y),
                            );
                            let text_color = if selected {
                                Color32::WHITE
                            } else {
                                TEXT_PRIMARY
                            };
                            let mut row_ui =
                                ui.new_child(egui::UiBuilder::new().max_rect(text_rect));
                            row_ui.shrink_clip_rect(text_rect);
                            row_ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(name).color(text_color),
                                        )
                                        .truncate()
                                        .selectable(false),
                                    );
                                },
                            );

                            let index_pos = *entry_index + 1;
                            let total = state.entries.len();
                            let resp = resp.on_hover_ui(|ui| {
                                ui.label(&entry.display_path);
                                let mut meta = format!("#{index_pos} of {total}");
                                if let Some(size) = entry.byte_size {
                                    meta.push_str("  ·  ");
                                    meta.push_str(&format_file_size(size));
                                }
                                ui.label(egui::RichText::new(meta).small().color(TEXT_SECONDARY));
                            });
                            if resp.clicked() {
                                actions.push(UiAction::SelectEntry(*entry_index));
                            }
                        }
                    }
                }
            });
    });

    if let Some(folder_path) = toggle_folder {
        if !state.expanded_folders.remove(&folder_path) {
            state.expanded_folders.insert(folder_path);
        }
        state.visible_rows_dirty = true;
    }
}

pub(super) fn middle_truncate_to_width(
    painter: &egui::Painter,
    text: &str,
    font_id: &FontId,
    max_width: f32,
) -> String {
    if max_width <= 0.0 || text.is_empty() {
        return String::new();
    }
    let full_w = painter
        .layout_no_wrap(text.to_owned(), font_id.clone(), Color32::WHITE)
        .size()
        .x;
    if full_w <= max_width {
        return text.to_owned();
    }

    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 2 {
        return "…".to_owned();
    }

    // Preserve up to ~10 trailing chars (typically sequence digits + extension) when fitting.
    let suffix_cap = chars.len().min(10);
    let make_candidate = |kept: usize| -> String {
        let right = (kept * 2 / 5).max(suffix_cap.min(kept.saturating_sub(1)));
        let left = kept.saturating_sub(right);
        let mut s = String::with_capacity(kept + 1);
        for &c in &chars[..left] {
            s.push(c);
        }
        s.push('…');
        if right > 0 {
            for &c in &chars[chars.len() - right..] {
                s.push(c);
            }
        }
        s
    };

    let mut lo = 1usize;
    let mut hi = chars.len() - 1;
    let mut best = String::from("…");
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let cand = make_candidate(mid);
        let w = painter
            .layout_no_wrap(cand.clone(), font_id.clone(), Color32::WHITE)
            .size()
            .x;
        if w <= max_width {
            best = cand;
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    best
}

pub(super) fn compute_visible_tree_rows(
    nodes: &[FileTreeNode],
    entry_search_paths: &[String],
    expanded_folders: &HashSet<String>,
    needle: &str,
) -> Vec<usize> {
    if needle.is_empty() {
        let mut visible = Vec::with_capacity(nodes.len().min(256));
        let mut collapsed_depth: Option<usize> = None;

        for (idx, node) in nodes.iter().enumerate() {
            let node_depth = match node {
                FileTreeNode::Folder { depth, .. } | FileTreeNode::File { depth, .. } => *depth,
            };
            if let Some(min_depth) = collapsed_depth {
                if node_depth > min_depth {
                    continue;
                }
                collapsed_depth = None;
            }
            visible.push(idx);
            if let FileTreeNode::Folder { path, depth, .. } = node
                && !expanded_folders.contains(path)
            {
                collapsed_depth = Some(*depth);
            }
        }
        return visible;
    }

    let mut include = vec![false; nodes.len()];
    for (idx, node) in nodes.iter().enumerate() {
        if let FileTreeNode::File { entry_index, .. } = node
            && entry_search_paths
                .get(*entry_index)
                .is_some_and(|p| p.contains(needle))
        {
            include[idx] = true;
            let mut cur_parent = match node {
                FileTreeNode::File { parent, .. } | FileTreeNode::Folder { parent, .. } => *parent,
            };
            while let Some(p) = cur_parent {
                if include[p] {
                    break;
                }
                include[p] = true;
                cur_parent = match &nodes[p] {
                    FileTreeNode::Folder { parent, .. } | FileTreeNode::File { parent, .. } => {
                        *parent
                    }
                };
            }
        }
    }

    include
        .into_iter()
        .enumerate()
        .filter_map(|(idx, keep)| keep.then_some(idx))
        .collect()
}

#[derive(Default)]
struct TempFolderNode {
    path: String,
    name: String,
    files: Vec<(usize, String)>,
    subfolders: Vec<usize>,
    child_lookup: HashMap<String, usize>,
    image_count: usize,
}

pub(super) fn build_file_tree(entries: &[EntrySummary]) -> Vec<FileTreeNode> {
    let mut arena = vec![TempFolderNode::default()];

    for (entry_idx, entry) in entries.iter().enumerate() {
        let parts: Vec<&str> = entry
            .display_path
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        let Some((&file_name, dir_parts)) = parts.split_last() else {
            continue;
        };

        let mut folder_id = 0usize;
        arena[0].image_count += 1;

        for &dir_seg in dir_parts {
            let next_id = if let Some(&existing) = arena[folder_id].child_lookup.get(dir_seg) {
                existing
            } else {
                let parent_path = &arena[folder_id].path;
                let full_path = if parent_path.is_empty() {
                    dir_seg.to_owned()
                } else {
                    format!("{parent_path}/{dir_seg}")
                };
                let new_id = arena.len();
                arena.push(TempFolderNode {
                    path: full_path,
                    name: dir_seg.to_owned(),
                    ..Default::default()
                });
                arena[folder_id]
                    .child_lookup
                    .insert(dir_seg.to_owned(), new_id);
                arena[folder_id].subfolders.push(new_id);
                new_id
            };
            folder_id = next_id;
            arena[folder_id].image_count += 1;
        }

        arena[folder_id]
            .files
            .push((entry_idx, file_name.to_owned()));
    }

    let mut flat = Vec::with_capacity(entries.len() + arena.len());
    flatten_temp_folder(&arena, 0, 0, None, &mut flat);
    flat
}

fn flatten_temp_folder(
    arena: &[TempFolderNode],
    folder_id: usize,
    depth: usize,
    parent_node: Option<usize>,
    out: &mut Vec<FileTreeNode>,
) {
    let node = &arena[folder_id];
    for &(entry_index, ref file_name) in &node.files {
        out.push(FileTreeNode::File {
            entry_index,
            name: file_name.clone(),
            depth,
            parent: parent_node,
        });
    }
    for &sub_id in &node.subfolders {
        let sub = &arena[sub_id];
        let folder_node_idx = out.len();
        out.push(FileTreeNode::Folder {
            path: sub.path.clone(),
            name: sub.name.clone(),
            depth,
            image_count: sub.image_count,
            parent: parent_node,
        });
        flatten_temp_folder(arena, sub_id, depth + 1, Some(folder_node_idx), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_ui_frames(state: &mut UiState, ppp: f32, frames: usize) -> (f32, f32, f32, f32) {
        let ctx = egui::Context::default();
        crate::ui::apply_theme(&ctx);

        let mut frame1_sidebar = 0.0;
        let mut frame1_info = 0.0;
        for frame in 0..frames {
            let mut raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            };
            if let Some(vp) = raw_input.viewports.get_mut(&egui::ViewportId::ROOT) {
                vp.native_pixels_per_point = Some(ppp);
            }

            let mut full_output = ctx.run_ui(raw_input, |ui| {
                assert!(
                    (ui.pixels_per_point() - ppp).abs() < 1e-4,
                    "expected pixels_per_point {ppp}, got {}",
                    ui.pixels_per_point()
                );
                crate::ui::build_ui(ui, state);
            });
            full_output.textures_delta.clear();

            if frame == 0 {
                frame1_sidebar = state.files_sidebar_width;
                frame1_info = state.info_panel_width;
            }
        }
        (
            frame1_sidebar,
            state.files_sidebar_width,
            frame1_info,
            state.info_panel_width,
        )
    }

    fn sample_entries() -> Vec<EntrySummary> {
        (0..25)
            .map(|i| EntrySummary {
                display_path: format!("img_{i:03}_very_long_filename_sample.png"),
                byte_size: Some(120_000),
            })
            .collect()
    }

    #[test]
    fn files_sidebar_width_stays_stable_across_frames() {
        let mut failures = Vec::new();

        // 1. Active filter at 1.0x DPI
        {
            let mut state = UiState {
                source_label: Some(r"C:\Photos\Vacation".to_owned()),
                files_sidebar_open: true,
                files_sidebar_width: 260.0,
                can_resort: true,
                ..Default::default()
            };
            state.set_entries(sample_entries());
            state.file_filter = "img".to_owned();
            let (f1, f30, _, _) = run_ui_frames(&mut state, 1.0, 30);
            if (f30 - f1).abs() >= 0.01 || (f30 - 260.0).abs() >= 0.01 {
                failures.push(format!("active filter drifted: frame1={f1}, frame30={f30}"));
            }
        }

        // 2. Empty filter across DPI scales
        for ppp in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let mut state = UiState {
                source_label: Some(r"C:\Photos\Vacation".to_owned()),
                files_sidebar_open: true,
                files_sidebar_width: 260.0,
                can_resort: true,
                ..Default::default()
            };
            state.set_entries(sample_entries());
            let (f1, f30, _, _) = run_ui_frames(&mut state, ppp, 30);
            if (f30 - f1).abs() >= 0.01 || (f30 - 260.0).abs() >= 0.01 {
                failures.push(format!(
                    "empty filter drifted at ppp={ppp}: frame1={f1}, frame30={f30}"
                ));
            }
        }

        // 3. Deeply nested archive folders (depth up to 14, all expanded) at min & default widths
        for initial_w in [200.0, 260.0] {
            let mut state = UiState {
                source_label: Some(r"C:\Archives\Nested.cbz".to_owned()),
                archive_format: Some("ZIP"),
                files_sidebar_open: true,
                files_sidebar_width: initial_w,
                ..Default::default()
            };
            let nested_path = (1..=14)
                .map(|d| format!("folder_{d:02}"))
                .collect::<Vec<_>>()
                .join("/");
            state.set_entries(vec![EntrySummary {
                display_path: format!("{nested_path}/deep_image_with_a_long_name.png"),
                byte_size: Some(42_000),
            }]);
            state.ensure_file_tree_ready();
            for node in &state.file_tree {
                if let FileTreeNode::Folder { path, .. } = node {
                    state.expanded_folders.insert(path.clone());
                }
            }
            state.visible_rows_dirty = true;
            let (f1, f30, _, _) = run_ui_frames(&mut state, 1.0, 30);
            if (f30 - f1).abs() >= 0.01 || (f30 - initial_w).abs() >= 0.01 {
                failures.push(format!(
                    "nested folders drifted at initial_w={initial_w}: frame1={f1}, frame30={f30}"
                ));
            }
        }

        // 4. Right info panel across DPI scales (allow <= 1 px initial pixel rounding, zero multi-frame drift)
        for ppp in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let mut state = UiState {
                source_label: Some(r"C:\Photos\Japan".to_owned()),
                active_path: Some(Path::new(r"C:\Photos\Japan\IMG_0421.jpg").to_path_buf()),
                display_name: Some("IMG_0421.jpg".to_owned()),
                image_dimensions: Some((4032, 3024)),
                file_size: Some(3_842_120),
                format_name: Some("JPEG"),
                info_panel_open: true,
                info_panel_width: 300.0,
                ..Default::default()
            };
            let (_, _, f1, f30) = run_ui_frames(&mut state, ppp, 30);
            if (f30 - f1).abs() >= 0.01 || (f30 - 300.0).abs() > 1.0 {
                failures.push(format!(
                    "info panel drifted at ppp={ppp}: frame1={f1}, frame30={f30}"
                ));
            }
        }

        assert!(
            failures.is_empty(),
            "panel width drift:\n{}",
            failures.join("\n")
        );
    }
}
