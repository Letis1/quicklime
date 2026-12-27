use super::{ViewportRect, ViewportRenderer, ViewportTransform};

const CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 0.0056,
    g: 0.0060,
    b: 0.0075,
    a: 1.0,
};

/// Coordinates the custom image viewport pass and the `egui` chrome overlay pass.
pub struct FrameRenderer {
    viewport: ViewportRenderer,
    egui_renderer: egui_wgpu::Renderer,
}

impl FrameRenderer {
    /// Creates both the image viewport pipeline and the `egui` renderer for `format`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        Self::new_with_cache(device, queue, format, None)
    }

    /// Creates both renderers in parallel, sharing `pipeline_cache` when supported by the backend.
    pub fn new_with_cache(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        pipeline_cache: Option<wgpu::PipelineCache>,
    ) -> Self {
        let (viewport, egui_renderer) = std::thread::scope(|scope| {
            let egui_handle = scope.spawn(|| {
                egui_wgpu::Renderer::new(device, format, egui_wgpu::RendererOptions::default())
            });
            let viewport = ViewportRenderer::new(device, queue, format, pipeline_cache);
            let egui_renderer = egui_handle
                .join()
                .expect("egui renderer builder thread panicked");
            (viewport, egui_renderer)
        });
        Self {
            viewport,
            egui_renderer,
        }
    }

    /// Returns shared access to the underlying image viewport renderer.
    pub fn viewport(&self) -> &ViewportRenderer {
        &self.viewport
    }

    /// Returns mutable access to the underlying image viewport renderer.
    #[allow(dead_code)]
    pub fn viewport_mut(&mut self) -> &mut ViewportRenderer {
        &mut self.viewport
    }

    /// Applies `egui` texture uploads and returns texture IDs to free after frame submission.
    pub fn apply_texture_updates(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut textures_delta: egui::TexturesDelta,
    ) -> Vec<egui::TextureId> {
        // epaint panics on drop if any texture deltas remain unconsumed.
        for (id, deltas) in std::mem::take(&mut textures_delta.set) {
            for image_delta in &deltas {
                self.egui_renderer
                    .update_texture(device, queue, id, image_delta);
            }
        }
        let textures_to_free: Vec<egui::TextureId> = std::mem::take(&mut textures_delta.free)
            .into_iter()
            .collect();
        textures_delta.clear();
        textures_to_free
    }

    /// Releases `egui` textures that were retired during a frame.
    pub fn free_textures(&mut self, ids: &[egui::TextureId]) {
        for id in ids {
            self.egui_renderer.free_texture(id);
        }
    }

    /// Clears `target_view`, renders the image viewport inside `central_rect`, overlays `egui`, and submits.
    #[allow(clippy::too_many_arguments)]
    pub fn render_into_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_view: &wgpu::TextureView,
        surface_size: [u32; 2],
        pixels_per_point: f32,
        central_rect: egui::Rect,
        transform: ViewportTransform,
        paint_jobs: &[egui::ClippedPrimitive],
    ) -> (ViewportRect, bool) {
        let viewport_rect = logical_rect_to_physical(
            central_rect,
            pixels_per_point,
            surface_size[0],
            surface_size[1],
        );

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("quicklime_frame_encoder"),
        });

        // Clear the entire target once before drawing the viewport and UI chrome.
        {
            let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }

        let needs_more_tiles = self.viewport.render(
            device,
            &mut encoder,
            queue,
            target_view,
            viewport_rect,
            transform,
        );

        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: surface_size,
            pixels_per_point,
        };

        self.egui_renderer.update_buffers(
            device,
            queue,
            &mut encoder,
            paint_jobs,
            &screen_descriptor,
        );

        {
            let render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui_render_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut render_pass = render_pass.forget_lifetime();
            self.egui_renderer
                .render(&mut render_pass, paint_jobs, &screen_descriptor);
        }

        queue.submit(std::iter::once(encoder.finish()));
        (viewport_rect, needs_more_tiles)
    }
}

/// Converts an `egui` logical rectangle into a clamped physical-pixel viewport rectangle.
pub fn logical_rect_to_physical(
    rect: egui::Rect,
    pixels_per_point: f32,
    surface_width: u32,
    surface_height: u32,
) -> ViewportRect {
    if surface_width == 0 || surface_height == 0 {
        return ViewportRect::default();
    }

    let x0 = (rect.min.x * pixels_per_point).round().max(0.0) as u32;
    let y0 = (rect.min.y * pixels_per_point).round().max(0.0) as u32;
    let x1 = (rect.max.x * pixels_per_point).round().max(0.0) as u32;
    let y1 = (rect.max.y * pixels_per_point).round().max(0.0) as u32;

    let x = x0.min(surface_width);
    let y = y0.min(surface_height);
    let width = x1.min(surface_width).saturating_sub(x);
    let height = y1.min(surface_height).saturating_sub(y);

    ViewportRect {
        x,
        y,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{FrameRenderer, logical_rect_to_physical};
    use crate::render::ViewportTransform;
    use crate::ui::{self, UiState};

    fn create_headless_device() -> (wgpu::Device, wgpu::Queue) {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .or_else(|_| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            }))
        })
        .expect("failed to acquire headless wgpu adapter");

        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("quicklime_headless_test_device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .expect("failed to create headless wgpu device")
    }

    fn render_offscreen_frame(
        width: u32,
        height: u32,
        ui_state: &mut UiState,
        sample_image: Option<(u32, u32, &[u8])>,
        transform: ViewportTransform,
    ) -> (Vec<u8>, crate::render::ViewportRect) {
        let (rgba, rect, _) = render_offscreen_frame_with_max_dim(
            width,
            height,
            ui_state,
            sample_image,
            transform,
            None,
        );
        (rgba, rect)
    }

    fn render_offscreen_frame_with_max_dim(
        width: u32,
        height: u32,
        ui_state: &mut UiState,
        sample_image: Option<(u32, u32, &[u8])>,
        transform: ViewportTransform,
        max_dim_override: Option<u32>,
    ) -> (Vec<u8>, crate::render::ViewportRect, usize) {
        let (rgba, rect, tile_count, _) = render_offscreen_frame_tiles_info(
            width,
            height,
            ui_state,
            sample_image,
            transform,
            max_dim_override,
        );
        (rgba, rect, tile_count)
    }

    fn render_offscreen_frame_with_popup(
        width: u32,
        height: u32,
        ui_state: &mut UiState,
        sample_image: Option<(u32, u32, &[u8])>,
        transform: ViewportTransform,
        open_popup: Option<egui::Id>,
    ) -> (Vec<u8>, crate::render::ViewportRect) {
        let (rgba, rect, _, _) = render_offscreen_frame_full(
            width,
            height,
            ui_state,
            sample_image,
            transform,
            None,
            open_popup,
        );
        (rgba, rect)
    }

    fn render_offscreen_frame_tiles_info(
        width: u32,
        height: u32,
        ui_state: &mut UiState,
        sample_image: Option<(u32, u32, &[u8])>,
        transform: ViewportTransform,
        max_dim_override: Option<u32>,
    ) -> (Vec<u8>, crate::render::ViewportRect, usize, usize) {
        render_offscreen_frame_full(
            width,
            height,
            ui_state,
            sample_image,
            transform,
            max_dim_override,
            None,
        )
    }

    fn render_offscreen_frame_full(
        width: u32,
        height: u32,
        ui_state: &mut UiState,
        sample_image: Option<(u32, u32, &[u8])>,
        transform: ViewportTransform,
        max_dim_override: Option<u32>,
        open_popup: Option<egui::Id>,
    ) -> (Vec<u8>, crate::render::ViewportRect, usize, usize) {
        let (device, queue) = create_headless_device();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;

        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let egui_ctx = egui::Context::default();
        ui::apply_theme(&egui_ctx);

        let mut renderer = FrameRenderer::new(&device, &queue, format);
        if max_dim_override.is_some() {
            renderer
                .viewport_mut()
                .set_max_texture_dim_override(max_dim_override);
        }
        if let Some((img_w, img_h, rgba)) = sample_image {
            renderer
                .viewport_mut()
                .set_image(&device, &queue, img_w, img_h, rgba)
                .expect("offscreen sample image upload failed");
        }
        let tile_count = renderer.viewport_mut().tile_count();

        let mut last_rect = crate::render::ViewportRect::default();
        if let Some(popup_id) = open_popup {
            egui::Popup::open_id(&egui_ctx, popup_id);
        }
        for pass_idx in 0..16 {
            let raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width as f32, height as f32),
                )),
                time: open_popup.map(|_| pass_idx as f64 * 0.5),
                ..Default::default()
            };

            let mut frame_output = None;
            let full_output = egui_ctx.run_ui(raw_input, |ui| {
                frame_output = Some(ui::build_ui(ui, ui_state));
            });
            let ui_output = frame_output.expect("egui UI closure always executes");

            if let (Some(censor), Some((img_w, img_h, img_rgba))) = (&ui_state.censor, sample_image)
                && let Some(rect) = censor.rect
            {
                let rect = rect.clamped(img_w, img_h);
                match censor.mode {
                    crate::ops::CensorMode::Black => {
                        renderer
                            .viewport_mut()
                            .set_overlay_patch(
                                &device,
                                &queue,
                                [rect.x, rect.y],
                                [rect.width, rect.height],
                                1,
                                1,
                                &[0, 0, 0, 255],
                            )
                            .expect("offscreen black overlay patch upload failed");
                    }
                    crate::ops::CensorMode::Pixelate | crate::ops::CensorMode::Blur => {
                        let source_frame = crate::codec::DecodedFrame {
                            width: img_w,
                            height: img_h,
                            rgba: img_rgba.to_vec(),
                            delay: std::time::Duration::ZERO,
                        };
                        let (pw, ph, patch_rgba) = crate::ops::render_censor_preview_rgba(
                            &source_frame,
                            rect,
                            censor.mode,
                            censor.strength,
                            1024,
                        )
                        .expect("offscreen censor preview failed");
                        renderer
                            .viewport_mut()
                            .set_overlay_patch(
                                &device,
                                &queue,
                                [rect.x, rect.y],
                                [rect.width, rect.height],
                                pw,
                                ph,
                                &patch_rgba,
                            )
                            .expect("offscreen censor overlay patch upload failed");
                    }
                }
            } else {
                renderer.viewport_mut().clear_overlay_patch();
            }

            let pixels_per_point = full_output.pixels_per_point;
            let textures_to_free =
                renderer.apply_texture_updates(&device, &queue, full_output.textures_delta);
            let paint_jobs = egui_ctx.tessellate(full_output.shapes, pixels_per_point);

            let (rect, needs_more_tiles) = renderer.render_into_view(
                &device,
                &queue,
                &target_view,
                [width, height],
                pixels_per_point,
                ui_output.central_rect,
                transform,
                &paint_jobs,
            );
            last_rect = rect;
            renderer.free_textures(&textures_to_free);
            let min_passes = if open_popup.is_some() { 3 } else { 2 };
            if pass_idx + 1 >= min_passes && !needs_more_tiles {
                break;
            }
        }
        let loaded_tile_count = renderer.viewport_mut().loaded_tile_count();

        let bytes_per_pixel = 4u32;
        let unpadded_row_bytes = width * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row_bytes = unpadded_row_bytes.div_ceil(align) * align;

        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen_readback"),
            size: u64::from(padded_row_bytes) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offscreen_copy_encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("wgpu device poll failed");
        rx.recv()
            .expect("map callback dropped")
            .expect("buffer mapping failed");

        let mapped = slice
            .get_mapped_range()
            .expect("failed to map readback buffer");
        let mut rgba = Vec::with_capacity((unpadded_row_bytes * height) as usize);
        for row in 0..height as usize {
            let start = row * padded_row_bytes as usize;
            let end = start + unpadded_row_bytes as usize;
            rgba.extend_from_slice(&mapped[start..end]);
        }
        drop(mapped);
        readback.unmap();

        (rgba, last_rect, tile_count, loaded_tile_count)
    }

    fn maybe_dump_png(name: &str, width: u32, height: u32, rgba: &[u8]) {
        let Ok(dir) = std::env::var("QUICKLIME_DUMP_FRAME_DIR") else {
            return;
        };
        let dir_path = PathBuf::from(dir);
        std::fs::create_dir_all(&dir_path).expect("failed to create frame dump directory");
        let file_path = dir_path.join(format!("{name}.png"));
        let file = std::fs::File::create(&file_path).expect("failed to create PNG file");
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("failed to write PNG header");
        writer
            .write_image_data(rgba)
            .expect("failed to write PNG pixel data");
    }

    #[test]
    fn logical_rect_clamps_to_surface_bounds() {
        let rect = egui::Rect::from_min_max(egui::pos2(-5.0, 34.0), egui::pos2(800.0, 600.0));
        let phys = logical_rect_to_physical(rect, 1.5, 1000, 800);
        assert_eq!(phys.x, 0);
        assert_eq!(phys.y, 51);
        assert_eq!(phys.width, 1000);
        assert_eq!(phys.height, 749);
    }

    #[test]
    fn empty_surface_yields_invalid_viewport_rect() {
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(500.0, 400.0));
        let phys = logical_rect_to_physical(rect, 1.0, 0, 400);
        assert!(!phys.is_valid());
    }

    #[test]
    fn headless_render_empty_state_and_inspector_drawer() {
        let width = 1280;
        let height = 800;

        let mut empty_state = UiState::default();
        let (rgba_empty, rect_empty) = render_offscreen_frame(
            width,
            height,
            &mut empty_state,
            None,
            ViewportTransform::default(),
        );
        assert_eq!(rect_empty.x, 0);
        assert_eq!(rect_empty.y, 40);
        assert_eq!(rect_empty.width, width);
        assert!(
            rect_empty.y + rect_empty.height < height && rect_empty.height >= height - 76,
            "expected viewport between top toolbar and bottom status bar, got {rect_empty:?}"
        );

        let toolbar_has_bright_glyphs = rgba_empty[..(width * 40 * 4) as usize]
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] > 140 || px[1] > 140 || px[2] > 140);
        assert!(
            toolbar_has_bright_glyphs,
            "expected rasterized icon glyphs in top toolbar"
        );
        maybe_dump_png("phase0_empty", width, height, &rgba_empty);

        let mut panels_state = UiState {
            files_sidebar_open: true,
            info_panel_open: true,
            ..Default::default()
        };
        let (rgba_drawer, rect_drawer) = render_offscreen_frame(
            width,
            height,
            &mut panels_state,
            None,
            ViewportTransform::default(),
        );
        assert_eq!(rect_drawer.y, rect_empty.y);
        assert_eq!(rect_drawer.height, rect_empty.height);
        assert!(
            rect_drawer.x > 0 && rect_drawer.x + rect_drawer.width < width,
            "left sidebar and right info panel should reserve horizontal space outside viewport"
        );
        maybe_dump_png("phase0_drawer", width, height, &rgba_drawer);
    }

    #[test]
    fn headless_render_viewport_image_sample() {
        let width = 1280;
        let height = 800;
        let img_w = 256u32;
        let img_h = 256u32;

        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                if x < 6 || y < 6 || x >= img_w - 6 || y >= img_h - 6 {
                    rgba_img.extend_from_slice(&[230, 190, 60, 255]);
                } else {
                    rgba_img.extend_from_slice(&[40, 180, 220, 255]);
                }
            }
        }

        let mut state = UiState {
            active_path: Some(PathBuf::from("sample.png")),
            ..Default::default()
        };
        let (rgba_frame, rect) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("phase0_sample_image", width, height, &rgba_frame);

        let cx = rect.x + rect.width / 2;
        let cy = rect.y + rect.height / 2;
        let idx = ((cy * width + cx) * 4) as usize;
        let center_px = &rgba_frame[idx..idx + 4];
        assert!(
            (i16::from(center_px[0]) - 40).abs() <= 2
                && (i16::from(center_px[1]) - 180).abs() <= 2
                && (i16::from(center_px[2]) - 220).abs() <= 2
                && center_px[3] == 255,
            "unexpected center viewport pixel: {center_px:?}"
        );
    }

    #[test]
    fn headless_render_phase1_active_viewer() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="240">
            <rect width="320" height="240" rx="24" fill="rgb(32, 48, 72)"/>
            <circle cx="160" cy="120" r="76" fill="rgb(95, 200, 140)"/>
        </svg>"#;
        let decoded = crate::codec::decode_bytes(svg, Some("svg")).expect("SVG decode failed");
        let frame = &decoded.frames[0];

        let mut state = UiState {
            active_path: Some(PathBuf::from(r"C:\Pictures\demo_vector.svg")),
            display_name: Some("demo_vector.svg".to_owned()),
            entry_index: 4,
            entry_count: 18,
            image_dimensions: Some((frame.width, frame.height)),
            file_size: Some(42_500),
            format_name: Some(decoded.format_name),
            info_panel_open: true,
            zoom_mode: crate::render::ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            anim_frame_index: 2,
            anim_frame_count: 12,
            anim_playing: true,
            ..Default::default()
        };

        let width = 1280;
        let height = 800;
        let (rgba, rect) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((frame.width, frame.height, &frame.rgba)),
            ViewportTransform::default(),
        );
        maybe_dump_png("phase1_viewer", width, height, &rgba);

        let cx = rect.x + rect.width / 2;
        let cy = rect.y + rect.height / 2;
        let idx = ((cy * width + cx) * 4) as usize;
        let center_px = &rgba[idx..idx + 4];
        assert!(
            (i16::from(center_px[0]) - 95).abs() <= 3
                && (i16::from(center_px[1]) - 200).abs() <= 3
                && (i16::from(center_px[2]) - 140).abs() <= 3,
            "unexpected decoded SVG center pixel: {center_px:?}"
        );
    }

    #[test]
    fn headless_render_phase2_archive_drawer_and_password_modal() {
        let img_w = 240u32;
        let img_h = 180u32;
        let rgba_img = [70, 140, 210, 255].repeat((img_w * img_h) as usize);

        let mut drawer_state = UiState {
            source_label: Some(r"C:\Comics\Vol_01.cbz".to_owned()),
            active_full_label: Some(r"C:\Comics\Vol_01.cbz :: ch1/002.png".to_owned()),
            display_name: Some("002.png".to_owned()),
            archive_format: Some("ZIP"),
            entry_index: 2,
            entry_count: 4,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(238_400),
            format_name: Some("PNG"),
            files_sidebar_open: true,
            ..Default::default()
        };
        drawer_state.set_entries(vec![
            crate::source::EntrySummary {
                display_path: "cover.jpg".to_owned(),
                byte_size: Some(120_000),
            },
            crate::source::EntrySummary {
                display_path: "ch1/001.png".to_owned(),
                byte_size: Some(245_000),
            },
            crate::source::EntrySummary {
                display_path: "ch1/002.png".to_owned(),
                byte_size: Some(238_400),
            },
            crate::source::EntrySummary {
                display_path: "ch2/001_very_long_chapter_title_for_truncation_check.png".to_owned(),
                byte_size: Some(312_000),
            },
        ]);
        drawer_state.expand_ancestors_of(2);

        let width = 1280;
        let height = 800;
        let (rgba_drawer, rect_drawer) = render_offscreen_frame(
            width,
            height,
            &mut drawer_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        assert!(rect_drawer.width < width);
        maybe_dump_png("phase2_archive_drawer", width, height, &rgba_drawer);

        drawer_state.password_prompt = Some(ui::PasswordPromptState {
            archive_path: PathBuf::from(r"C:\Comics\Locked.7z"),
            archive_name: "Locked.7z".to_owned(),
            password: "secret".to_owned(),
            error_message: Some("Incorrect password.".to_owned()),
            request_focus: false,
            resume_entry_index: Some(0),
        });
        let (rgba_modal, _) = render_offscreen_frame(
            width,
            height,
            &mut drawer_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        let center_idx = (((height / 2) * width + (width / 2)) * 4) as usize;
        let modal_center_px = &rgba_modal[center_idx..center_idx + 4];
        assert!(
            modal_center_px[0] < 80 && modal_center_px[1] < 80 && modal_center_px[2] < 80,
            "expected opaque password modal over screen center, got {modal_center_px:?}"
        );
        maybe_dump_png("phase2_password_modal", width, height, &rgba_modal);
    }

    #[test]
    fn headless_render_phase2_cjk_tree() {
        let img_w = 180u32;
        let img_h = 240u32;
        let rgba_img = [60, 175, 130, 255].repeat((img_w * img_h) as usize);

        let mut state = UiState {
            source_label: Some(r"C:\Manga\転生したらスライムだった件1-24.zip".to_owned()),
            active_full_label: Some(
                r"C:\Manga\転生したらスライムだった件1-24.zip :: 転生したらスライムだった件 01/00001.jpg".to_owned(),
            ),
            display_name: Some("00001.jpg".to_owned()),
            archive_format: Some("ZIP"),
            entry_index: 0,
            entry_count: 4,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(290_800),
            format_name: Some("JPEG"),
            files_sidebar_open: true,
            info_panel_open: true,
            ..Default::default()
        };
        state.set_entries(vec![
            crate::source::EntrySummary {
                display_path: "転生したらスライムだった件 01/00001.jpg".to_owned(),
                byte_size: Some(290_800),
            },
            crate::source::EntrySummary {
                display_path: "転生したらスライムだった件 01/00002.jpg".to_owned(),
                byte_size: Some(284_100),
            },
            crate::source::EntrySummary {
                display_path: "転生したらスライムだった件 02/00001.jpg".to_owned(),
                byte_size: Some(301_500),
            },
            crate::source::EntrySummary {
                display_path: "転生したらスライムだった件 10/00001.jpg".to_owned(),
                byte_size: Some(310_200),
            },
        ]);
        state.expand_ancestors_of(0);

        let width = 1280;
        let height = 800;
        let (rgba, _) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("phase2_tree_cjk", width, height, &rgba);
    }

    #[test]
    fn headless_1to1_parity_preserves_exact_rgb_columns() {
        let width = 64u32;
        let height = 64u32;
        let rgba_img = [
            255, 0, 0, 255, // red
            0, 255, 0, 255, // green
            0, 0, 255, 255, // blue
        ];
        let mut state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("parity.png")),
            ..Default::default()
        };
        let (rendered, rect) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((3, 1, &rgba_img)),
            ViewportTransform {
                zoom: 1.0,
                pan_offset: [0.0, 0.0],
                ..Default::default()
            },
        );
        assert_eq!(rect.width, width);
        assert_eq!(rect.height, height);

        let y = 32usize;
        let x0 = 31usize;
        let px = |x: usize| -> [u8; 4] {
            let idx = (y * width as usize + x) * 4;
            rendered[idx..idx + 4]
                .try_into()
                .expect("pixel slice length 4")
        };
        assert_eq!(px(x0), [255, 0, 0, 255], "red column corrupted");
        assert_eq!(px(x0 + 1), [0, 255, 0, 255], "green column corrupted");
        assert_eq!(px(x0 + 2), [0, 0, 255, 255], "blue column corrupted");
    }

    #[test]
    fn headless_transparent_texel_rgb_does_not_bleed_when_scaled() {
        let width = 64u32;
        let height = 64u32;

        let make_img = |transparent_rgb: [u8; 3]| -> Vec<u8> {
            let mut buf = Vec::with_capacity(4 * 4 * 4);
            for _y in 0..4 {
                for x in 0..4 {
                    if x < 2 {
                        buf.extend_from_slice(&[255, 0, 0, 255]);
                    } else {
                        buf.extend_from_slice(&[
                            transparent_rgb[0],
                            transparent_rgb[1],
                            transparent_rgb[2],
                            0,
                        ]);
                    }
                }
            }
            buf
        };

        let img_black_alpha0 = make_img([0, 0, 0]);
        let img_green_alpha0 = make_img([0, 255, 0]);

        for zoom in [1.5f32, 0.5f32] {
            let mut state_a = UiState {
                fullscreen: true,
                active_path: Some(PathBuf::from("alpha_a.png")),
                ..Default::default()
            };
            let mut state_b = UiState {
                fullscreen: true,
                active_path: Some(PathBuf::from("alpha_b.png")),
                ..Default::default()
            };
            let (out_a, _) = render_offscreen_frame(
                width,
                height,
                &mut state_a,
                Some((4, 4, &img_black_alpha0)),
                ViewportTransform {
                    zoom,
                    pan_offset: [0.0, 0.0],
                    ..Default::default()
                },
            );
            let (out_b, _) = render_offscreen_frame(
                width,
                height,
                &mut state_b,
                Some((4, 4, &img_green_alpha0)),
                ViewportTransform {
                    zoom,
                    pan_offset: [0.0, 0.0],
                    ..Default::default()
                },
            );
            assert_eq!(
                out_a, out_b,
                "fully transparent texel RGB bled into visible pixels at zoom {zoom}"
            );
        }
    }

    #[test]
    fn headless_smooth_toggle_switches_upscale_between_bilinear_and_nearest() {
        let width = 64u32;
        let height = 64u32;
        let rgba_img = [
            255, 0, 0, 255, // red
            0, 0, 255, 255, // blue
        ];

        let mut smooth_state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("smooth.png")),
            ..Default::default()
        };
        let (smooth_out, _) = render_offscreen_frame(
            width,
            height,
            &mut smooth_state,
            Some((2, 1, &rgba_img)),
            ViewportTransform {
                zoom: 3.0,
                pan_offset: [0.0, 0.0],
                smooth: true,
                ..ViewportTransform::default()
            },
        );

        let mut crisp_state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("crisp.png")),
            ..Default::default()
        };
        let (crisp_out, _) = render_offscreen_frame(
            width,
            height,
            &mut crisp_state,
            Some((2, 1, &rgba_img)),
            ViewportTransform {
                zoom: 3.0,
                pan_offset: [0.0, 0.0],
                smooth: false,
                ..ViewportTransform::default()
            },
        );

        // At zoom=3.0, a 2x1 image spans x=29..35 on row y=32.
        let y = 32usize;
        let mut saw_blended_in_smooth = false;
        for x in 29..35 {
            let idx = (y * width as usize + x) * 4;
            let spx = &smooth_out[idx..idx + 4];
            let cpx = &crisp_out[idx..idx + 4];
            if spx[0] > 0 && spx[2] > 0 {
                saw_blended_in_smooth = true;
            }
            assert!(
                cpx == [255, 0, 0, 255] || cpx == [0, 0, 255, 255],
                "expected pure red or blue pixel with Smooth OFF at x={x}, got {cpx:?}"
            );
        }
        assert!(
            saw_blended_in_smooth,
            "expected bilinearly blended transition pixels with Smooth ON"
        );
    }

    #[test]
    fn headless_heavy_minification_preserves_thin_lines() {
        let width = 64u32;
        let height = 64u32;
        let mut rgba_img = vec![0u8; 64 * 64 * 4];
        for y in 0..64usize {
            let is_line = y == 2;
            for x in 0..64usize {
                let idx = (y * 64 + x) * 4;
                let v = if is_line { 255u8 } else { 0u8 };
                rgba_img[idx] = v;
                rgba_img[idx + 1] = v;
                rgba_img[idx + 2] = v;
                rgba_img[idx + 3] = 255;
            }
        }

        let mut state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("thin_line.png")),
            ..Default::default()
        };
        let (rendered, _) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((64, 64, &rgba_img)),
            ViewportTransform {
                zoom: 0.125,
                pan_offset: [0.0, 0.0],
                smooth: true,
                ..ViewportTransform::default()
            },
        );

        let max_luma = rendered
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[0].max(px[1]).max(px[2]))
            .max()
            .unwrap_or(0);
        assert!(
            max_luma > 40,
            "thin 2px line nearly vanished during 8x minification (max_luma={max_luma})"
        );
    }

    #[test]
    fn headless_render_phase3b_delete_toolbar_and_confirm_modal() {
        let width = 1280u32;
        let height = 800u32;
        let img_w = 320u32;
        let img_h = 240u32;
        let rgba_img = [58, 128, 185, 255].repeat((img_w * img_h) as usize);

        let mut state = UiState {
            source_label: Some(r"C:\Pictures\Vacation".to_owned()),
            active_path: Some(PathBuf::from(
                r"C:\Pictures\Vacation\Vacation_2026_Okinawa_Coastal_Walkway_Sunset_Frame_0002.png",
            )),
            display_name: Some(
                "Vacation_2026_Okinawa_Coastal_Walkway_Sunset_Frame_0002.png".to_owned(),
            ),
            entry_index: 1,
            entry_count: 12,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(1_240_500),
            format_name: Some("PNG"),
            files_sidebar_open: true,
            can_delete_entry: true,
            can_resort: true,
            sort_order: crate::source::FolderSortOrder {
                key: crate::source::SortKey::DateModified,
                direction: crate::source::SortDirection::Descending,
            },
            sort_matched_explorer: true,
            undo_delete_name: Some("photo_01.png".to_owned()),
            toast: Some(ui::Toast {
                message: "Saved photo_01.png (lossless)".to_owned(),
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(10),
            }),
            ..Default::default()
        };
        state.set_entries(vec![
            crate::source::EntrySummary {
                display_path: "Vacation_2026_0001.png".to_owned(),
                byte_size: Some(980_000),
            },
            crate::source::EntrySummary {
                display_path: "Vacation_2026_Okinawa_Coastal_Walkway_Sunset_Frame_0002.png"
                    .to_owned(),
                byte_size: Some(1_240_500),
            },
            crate::source::EntrySummary {
                display_path: "Vacation_2026_0003.png".to_owned(),
                byte_size: Some(1_110_200),
            },
        ]);

        let (rgba_toolbar, _) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        let toolbar_has_bright_glyphs = rgba_toolbar[..(width * 40 * 4) as usize]
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] > 140 || px[1] > 140 || px[2] > 140);
        assert!(
            toolbar_has_bright_glyphs,
            "expected rasterized toolbar icons and File Pill glyphs"
        );
        maybe_dump_png("phase3b_delete_toolbar", width, height, &rgba_toolbar);

        state.files_sidebar_open = false;

        state.toast = None;
        state.delete_confirm = Some(ui::DeleteConfirmState {
            entry_id: crate::source::EntryId::FilePath(PathBuf::from(
                r"\\nas\photos\vacation\photo_02.png",
            )),
            expected_revision: crate::source::EntryRevision::default(),
            path: PathBuf::from(r"\\nas\photos\vacation\photo_02.png"),
            display_name: "photo_02.png".to_owned(),
            file_size: Some(1_240_500),
            reason: ui::PermanentDeleteReason::RecycleBinUnavailable(
                "Recycle Bin is unavailable for this location.".to_owned(),
            ),
            request_focus: false,
        });

        let (rgba_modal, _) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        let center_idx = (((height / 2) * width + (width / 2)) * 4) as usize;
        let modal_center_px = &rgba_modal[center_idx..center_idx + 4];
        assert!(
            modal_center_px[0] < 80 && modal_center_px[1] < 80 && modal_center_px[2] < 80,
            "expected opaque permanent-delete modal over screen center, got {modal_center_px:?}"
        );
        maybe_dump_png("phase3b_delete_confirm_modal", width, height, &rgba_modal);
    }

    #[test]
    fn headless_render_context_menu_stays_compact() {
        let width = 1280u32;
        let height = 800u32;
        let img_w = 320u32;
        let img_h = 240u32;
        let rgba_img = [58, 128, 185, 255].repeat((img_w * img_h) as usize);

        let mut state = UiState {
            source_label: Some(r"C:\Pictures\Vacation".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Pictures\Vacation\photo_02.png")),
            display_name: Some("photo_02.png".to_owned()),
            entry_index: 1,
            entry_count: 12,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(1_240_500),
            format_name: Some("PNG"),
            can_delete_entry: true,
            can_resort: true,
            context_menu_pos: Some(egui::pos2(380.0, 180.0)),
            ..Default::default()
        };

        let (rgba, _) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );

        // At x=720, y=220 (far right of a compact ~252px menu anchored at x=380), pixel should remain dark canvas.
        let idx = ((220 * width + 720) * 4) as usize;
        let px = &rgba[idx..idx + 4];
        assert!(
            px[0] < 24 && px[1] < 24 && px[2] < 28,
            "context menu leaked past compact width at x=720: {px:?}"
        );
        maybe_dump_png("phase3d_context_menu", width, height, &rgba);
    }

    #[test]
    fn headless_render_top_bar_popovers_and_narrow_layout() {
        let img_w = 320u32;
        let img_h = 240u32;
        let rgba_img = [58, 128, 185, 255].repeat((img_w * img_h) as usize);

        let mut state = UiState {
            source_label: Some(r"C:\Pictures\Vacation".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Pictures\Vacation\photo_02.png")),
            display_name: Some("photo_02.png".to_owned()),
            entry_index: 1,
            entry_count: 12,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(1_240_500),
            format_name: Some("PNG"),
            can_delete_entry: true,
            can_rename_entry: true,
            can_resort: true,
            can_save_in_place: true,
            can_edit_undo: true,
            edit_dirty: true,
            ..Default::default()
        };

        let (rgba_edit, _) = render_offscreen_frame_with_popup(
            1280,
            800,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
            Some(egui::Id::unique("top_bar_edit_popover")),
        );
        // Edit popover stays anchored on the left side under Edit; x=520, y=120 remains dark canvas.
        let edit_outside_px = &rgba_edit[((120 * 1280 + 520) * 4) as usize..][..4];
        assert!(
            edit_outside_px[0] < 24 && edit_outside_px[1] < 24 && edit_outside_px[2] < 28,
            "edit popover leaked past compact width at x=520: {edit_outside_px:?}"
        );
        // Inside the Edit popover near x=150..380, y=60..220 should be bright popup glyphs.
        let edit_has_popover = (60..220).any(|y| {
            (150..380).any(|x| {
                let px = &rgba_edit[((y * 1280 + x) * 4) as usize..][..4];
                px[0] > 140 || px[1] > 140 || px[2] > 140
            })
        });
        assert!(
            edit_has_popover,
            "expected visible Edit popover under top bar"
        );
        maybe_dump_png("top_bar_edit_popover", 1280, 800, &rgba_edit);

        let (rgba_more, _) = render_offscreen_frame_with_popup(
            1280,
            800,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
            Some(egui::Id::unique("top_bar_more_popover")),
        );
        let more_has_popover = (60..220).any(|y| {
            (1020..1260).any(|x| {
                let px = &rgba_more[((y * 1280 + x) * 4) as usize..][..4];
                px[0] > 140 || px[1] > 140 || px[2] > 140
            })
        });
        assert!(
            more_has_popover,
            "expected visible More popover under top bar"
        );
        maybe_dump_png("top_bar_more_popover", 1280, 800, &rgba_more);

        let (rgba_narrow, _) = render_offscreen_frame(
            760,
            560,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("top_bar_narrow_760", 760, 560, &rgba_narrow);
    }

    #[test]
    fn headless_render_phase3e_rename_and_integration_modals() {
        let width = 1280u32;
        let height = 800u32;
        let img_w = 320u32;
        let img_h = 240u32;
        let rgba_img = [58, 128, 185, 255].repeat((img_w * img_h) as usize);

        let mut rename_state = UiState {
            source_label: Some(r"C:\Pictures\Vacation".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Pictures\Vacation\photo_02.png")),
            display_name: Some("photo_02.png".to_owned()),
            entry_index: 1,
            entry_count: 12,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(1_240_500),
            format_name: Some("PNG"),
            can_delete_entry: true,
            can_rename_entry: true,
            rename_prompt: Some(ui::RenameState {
                entry_id: crate::source::EntryId::FilePath(PathBuf::from(
                    r"C:\Pictures\Vacation\photo_02.png",
                )),
                expected_revision: crate::source::EntryRevision::default(),
                old_path: PathBuf::from(r"C:\Pictures\Vacation\photo_02.png"),
                old_name: "photo_02.png".to_owned(),
                new_name: "sunset_02.png".to_owned(),
                error_message: None,
                request_focus: true,
            }),
            ..Default::default()
        };

        let (rgba_rename, _) = render_offscreen_frame(
            width,
            height,
            &mut rename_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("phase3e_rename_modal", width, height, &rgba_rename);

        let mut integ_state = UiState {
            windows_integration: Some(ui::WindowsIntegrationState {
                status: crate::platform::WindowsIntegrationStatus {
                    exe_path: r"C:\Apps\Quicklime\quicklime.exe".to_owned(),
                    images_registered: true,
                    images_path_matches: true,
                    images_needs_refresh: false,
                    archive_menu_registered: true,
                    archive_menu_path_matches: false,
                    folder_menu_registered: false,
                    folder_menu_path_matches: false,
                },
                status_message: Some("File associations updated.".to_owned()),
                error_message: None,
            }),
            ..Default::default()
        };

        let (rgba_integ, _) = render_offscreen_frame(
            width,
            height,
            &mut integ_state,
            None,
            ViewportTransform::default(),
        );
        maybe_dump_png("phase3e_windows_integration", width, height, &rgba_integ);
    }

    #[test]
    fn headless_render_anim_seeking_indicator() {
        let width = 1280u32;
        let height = 800u32;
        let img_w = 320u32;
        let img_h = 240u32;
        let rgba_img = [58, 128, 185, 255].repeat((img_w * img_h) as usize);

        let mut seek_state = UiState {
            source_label: Some(r"C:\Animations".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Animations\long_clip.gif")),
            display_name: Some("long_clip.gif".to_owned()),
            entry_index: 0,
            entry_count: 1,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(48_500_000),
            format_name: Some("GIF"),
            anim_frame_index: 499,
            anim_frame_count: 500,
            anim_playing: false,
            anim_seeking: true,
            anim_seek_progress: Some(0.45),
            ..Default::default()
        };

        let (rgba_seek, _) = render_offscreen_frame(
            width,
            height,
            &mut seek_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("phase3e_anim_seeking", width, height, &rgba_seek);
    }

    #[test]
    fn headless_render_info_panel_with_metadata() {
        use crate::codec::{ImageMetadata, MetadataEntry};
        use crate::platform::FileSystemMeta;

        let width = 1280u32;
        let height = 800u32;
        let img_w = 320u32;
        let img_h = 240u32;
        let rgba_img = [58, 128, 185, 255].repeat((img_w * img_h) as usize);

        let mut info_state = UiState {
            source_label: Some(r"C:\Photos\Japan".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Japan\IMG_0421.jpg")),
            display_name: Some("IMG_0421.jpg".to_owned()),
            entry_index: 3,
            entry_count: 24,
            image_dimensions: Some((4032, 3024)),
            file_size: Some(3_842_120),
            format_name: Some("JPEG"),
            info_panel_open: true,
            info_panel_width: 310.0,
            image_metadata: ImageMetadata {
                color_info: Some("8-bit YCbCr".to_owned()),
                icc_profile: Some("Display P3".to_owned()),
                exif: vec![
                    MetadataEntry {
                        key: "Camera Make".to_owned(),
                        value: "Fujifilm".to_owned(),
                    },
                    MetadataEntry {
                        key: "Camera Model".to_owned(),
                        value: "X-T5".to_owned(),
                    },
                    MetadataEntry {
                        key: "Exposure".to_owned(),
                        value: "1/250 s".to_owned(),
                    },
                    MetadataEntry {
                        key: "Aperture".to_owned(),
                        value: "f/2.8".to_owned(),
                    },
                    MetadataEntry {
                        key: "ISO".to_owned(),
                        value: "160".to_owned(),
                    },
                    MetadataEntry {
                        key: "GPS Location".to_owned(),
                        value: "35.689500, 139.691700".to_owned(),
                    },
                ],
                text_and_xmp: vec![
                    MetadataEntry {
                        key: "XMP CreatorTool".to_owned(),
                        value: "Capture One 23".to_owned(),
                    },
                    MetadataEntry {
                        key: "parameters".to_owned(),
                        value: "masterpiece, scenic mountain sunrise over calm lake, soft mist"
                            .to_owned(),
                    },
                ],
            },
            fs_metadata: Some(FileSystemMeta {
                created: Some("2026-12-01 14:22:08".to_owned()),
                modified: Some("2026-12-01 18:05:41".to_owned()),
                accessed: Some("2026-12-05 21:15:00".to_owned()),
                exact_bytes: 3_842_120,
                attributes: vec!["Read-Only", "Archive"],
                symlink_target: None,
            }),
            ..Default::default()
        };

        let (rgba_info, _) = render_offscreen_frame(
            width,
            height,
            &mut info_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("phase3e_info_metadata", width, height, &rgba_info);
    }

    #[test]
    fn headless_render_crop_mode() {
        use crate::ops::{CropAspectPreset, CropRect};
        use crate::render::{
            CROP_VIEWPORT_PADDING_LOGICAL, ZoomMode, compute_effective_zoom_padded,
        };
        use crate::ui::CropUiState;

        let width = 1280u32;
        let height = 800u32;
        let img_w = 1600u32;
        let img_h = 1200u32;
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let checker = ((x / 64) + (y / 64)) % 2 == 0;
                let r = if checker { 120 } else { 70 };
                let g = ((x * 200) / img_w) as u8;
                let b = ((y * 220) / img_h) as u8;
                rgba_img.extend_from_slice(&[r, g, b, 255]);
            }
        }

        let mut crop_state = UiState {
            source_label: Some(r"C:\Photos\Japan".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Japan\IMG_0421.png")),
            display_name: Some("IMG_0421.png".to_owned()),
            entry_index: 3,
            entry_count: 24,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(842_120),
            format_name: Some("PNG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            viewport_surface_size: [width, height],
            edit_dirty: true,
            can_save_in_place: true,
            crop: Some(CropUiState {
                rect: Some(CropRect::full(img_w, img_h)),
                preset: CropAspectPreset::Free,
                swapped: false,
                show_thirds: true,
                drag: None,
            }),
            ..Default::default()
        };

        let (_, vp_rect) = render_offscreen_frame(
            width,
            height,
            &mut crop_state,
            None,
            ViewportTransform::default(),
        );
        let zoom = compute_effective_zoom_padded(
            ZoomMode::ShrinkToFit,
            [img_w, img_h],
            [vp_rect.width, vp_rect.height],
            CROP_VIEWPORT_PADDING_LOGICAL,
        );
        crop_state.zoom_percent = zoom * 100.0;
        let (rgba_crop, _) = render_offscreen_frame(
            width,
            height,
            &mut crop_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform {
                zoom,
                pan_offset: [0.0, 0.0],
                smooth: true,
                monochrome: false,
                ..ViewportTransform::default()
            },
        );
        maybe_dump_png("phase4a_crop_mode", width, height, &rgba_crop);
    }

    #[test]
    fn headless_render_censor_mode() {
        use crate::ops::{CensorMode, CropRect};
        use crate::render::{
            CROP_VIEWPORT_PADDING_LOGICAL, ZoomMode, compute_effective_zoom_padded,
            compute_image_screen_mapping,
        };
        use crate::ui::CensorUiState;

        let width = 1280u32;
        let height = 800u32;
        let img_w = 1600u32;
        let img_h = 1200u32;
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let checker = ((x / 32) + (y / 32)) % 2 == 0;
                let r = if checker { 190 } else { 45 };
                let g = ((x * 200) / img_w) as u8;
                let b = ((y * 220) / img_h) as u8;
                rgba_img.extend_from_slice(&[r, g, b, 255]);
            }
        }
        let rect = CropRect {
            x: 420,
            y: 260,
            width: 460,
            height: 220,
        };
        let mut censor = CensorUiState::new(CensorMode::Pixelate, 24);
        censor.rect = Some(rect);

        let mut censor_state = UiState {
            source_label: Some(r"C:\Photos\Japan".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Japan\IMG_0421.png")),
            display_name: Some("IMG_0421.png".to_owned()),
            entry_index: 3,
            entry_count: 24,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(842_120),
            format_name: Some("PNG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            viewport_surface_size: [width, height],
            edit_dirty: true,
            can_edit_undo: true,
            can_save_in_place: true,
            censor: Some(censor),
            ..Default::default()
        };

        let (_, vp_rect) = render_offscreen_frame(
            width,
            height,
            &mut censor_state,
            None,
            ViewportTransform::default(),
        );
        let zoom = compute_effective_zoom_padded(
            ZoomMode::ShrinkToFit,
            [img_w, img_h],
            [vp_rect.width, vp_rect.height],
            CROP_VIEWPORT_PADDING_LOGICAL,
        );
        censor_state.zoom_percent = zoom * 100.0;
        let transform = ViewportTransform {
            zoom,
            pan_offset: [0.0, 0.0],
            smooth: true,
            monochrome: false,
            ..ViewportTransform::default()
        };
        let (rgba_censor, _) = render_offscreen_frame(
            width,
            height,
            &mut censor_state,
            Some((img_w, img_h, &rgba_img)),
            transform,
        );
        assert!(vp_rect.height > 600);

        let mut baseline_state = UiState {
            source_label: Some(r"C:\Photos\Japan".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Japan\IMG_0421.png")),
            display_name: Some("IMG_0421.png".to_owned()),
            entry_index: 3,
            entry_count: 24,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(842_120),
            format_name: Some("PNG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: zoom * 100.0,
            viewport_surface_size: [width, height],
            edit_dirty: true,
            can_edit_undo: true,
            can_save_in_place: true,
            censor: Some(CensorUiState::new(CensorMode::Pixelate, 24)),
            ..Default::default()
        };
        let (rgba_baseline, _) = render_offscreen_frame(
            width,
            height,
            &mut baseline_state,
            Some((img_w, img_h, &rgba_img)),
            transform,
        );

        let mapping = compute_image_screen_mapping(
            vp_rect,
            1.0,
            [img_w, img_h],
            ZoomMode::ShrinkToFit,
            [0.0, 0.0],
            true,
            CROP_VIEWPORT_PADDING_LOGICAL,
        )
        .expect("image screen mapping");
        let [bx0, by0] = mapping.image_to_screen(rect.x as f32, rect.y as f32);
        let [bx1, by1] =
            mapping.image_to_screen((rect.x + rect.width) as f32, (rect.y + rect.height) as f32);
        let ix0 = (bx0 as u32).saturating_add(8);
        let iy0 = (by0 as u32).saturating_add(8);
        let ix1 = (bx1 as u32).saturating_sub(8);
        let iy1 = (by1 as u32).saturating_sub(8);

        let mut changed_inside = 0usize;
        for sy in iy0..iy1 {
            for sx in ix0..ix1 {
                let idx = ((sy * width + sx) * 4) as usize;
                if rgba_censor[idx..idx + 4] != rgba_baseline[idx..idx + 4] {
                    changed_inside += 1;
                }
            }
        }
        assert!(
            changed_inside > 500,
            "expected live Pixelate preview inside selection, only {changed_inside} pixels changed"
        );

        // Block (0, 0) spans [420..444, 260..284], 100% inside a single uniform checker square,
        // so gamma/color at its center must match the baseline viewport pixel closely.
        let [gx, gy] = mapping.image_to_screen(432.0, 272.0);
        let g_idx = (((gy as u32) * width + (gx as u32)) * 4) as usize;
        for ch in 0..3 {
            let diff = rgba_censor[g_idx + ch].abs_diff(rgba_baseline[g_idx + ch]);
            assert!(
                diff <= 6,
                "expected sRGB gamma parity in uniform Block (0,0) channel {ch}: censor={} baseline={}",
                rgba_censor[g_idx + ch],
                rgba_baseline[g_idx + ch]
            );
        }

        let [ox, oy] = mapping.image_to_screen(120.0, 120.0);
        let out_idx = (((oy as u32) * width + (ox as u32)) * 4) as usize;
        assert_eq!(
            &rgba_censor[out_idx..out_idx + 4],
            &rgba_baseline[out_idx..out_idx + 4],
            "outside image pixel should remain untouched by live preview"
        );

        // Verify Black mode fills interior pixels with pure opaque black.
        if let Some(c) = &mut censor_state.censor {
            c.mode = CensorMode::Black;
        }
        let (rgba_black, _) = render_offscreen_frame(
            width,
            height,
            &mut censor_state,
            Some((img_w, img_h, &rgba_img)),
            transform,
        );
        let cx = (ix0 + ix1) / 2;
        let cy = (iy0 + iy1) / 2;
        let c_idx = ((cy * width + cx) * 4) as usize;
        assert_eq!(&rgba_black[c_idx..c_idx + 4], &[0, 0, 0, 255]);

        maybe_dump_png("censor_mode", width, height, &rgba_censor);
    }

    #[test]
    fn headless_render_resize_modal() {
        use crate::ui::ResizeModalState;

        let width = 1280u32;
        let height = 800u32;
        let img_w = 480u32;
        let img_h = 320u32;
        let rgba_img = [72, 132, 188, 255].repeat((img_w * img_h) as usize);

        let mut resize_state = UiState {
            source_label: Some(r"C:\Photos\Japan".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Japan\IMG_0421.png")),
            display_name: Some("IMG_0421.png".to_owned()),
            entry_index: 3,
            entry_count: 24,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(842_120),
            format_name: Some("PNG"),
            resize_modal: Some(ResizeModalState::new(1920, 1080)),
            ..Default::default()
        };

        let (rgba_resize, _) = render_offscreen_frame(
            width,
            height,
            &mut resize_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("phase4a_resize_modal", width, height, &rgba_resize);
    }

    #[test]
    fn headless_render_monochrome_filter_desaturates_color_image() {
        use crate::render::ZoomMode;
        let width = 320u32;
        let height = 240u32;
        let img_w = 128u32;
        let img_h = 128u32;
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let r = if x < img_w / 2 { 230 } else { 20 };
                let g = if y < img_h / 2 { 210 } else { 30 };
                let b = if (x + y) % 2 == 0 { 190 } else { 40 };
                rgba_img.extend_from_slice(&[r, g, b, 255]);
            }
        }

        let mut state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("color.png")),
            image_dimensions: Some((img_w, img_h)),
            zoom_mode: ZoomMode::ActualSize,
            ..Default::default()
        };

        let (rendered, vp_rect) = render_offscreen_frame(
            width,
            height,
            &mut state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform {
                zoom: 1.0,
                pan_offset: [0.0, 0.0],
                smooth: true,
                monochrome: true,
                ..ViewportTransform::default()
            },
        );

        let cx = vp_rect.x + vp_rect.width / 2;
        let cy = vp_rect.y + vp_rect.height / 2;
        let mut lumas = Vec::new();
        for dy in [-20i32, 20] {
            for dx in [-20i32, 20] {
                let px = ((cx as i32 + dx) as usize * 4)
                    + ((cy as i32 + dy) as usize * width as usize * 4);
                let (r, g, b) = (rendered[px], rendered[px + 1], rendered[px + 2]);
                assert!(
                    r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1,
                    "expected monochrome pixel at ({dx},{dy}), got rgb({r},{g},{b})"
                );
                lumas.push(r);
            }
        }
        // Top-left quadrant has brightest R+G (230, 210); bottom-right has darkest (20, 30).
        assert!(
            lumas[0] > lumas[3] + 50,
            "expected distinct quadrant luminances, got {lumas:?}"
        );
    }

    #[test]
    fn headless_tiled_viewport_matches_single_texture_seamlessly() {
        use crate::render::ZoomMode;

        let vp_w = 320u32;
        let vp_h = 240u32;
        let img_w = 160u32;
        let img_h = 96u32;

        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let on_seam_col = x == 47 || x == 48 || x == 95 || x == 96 || x == 143 || x == 144;
                let on_seam_row = y == 47 || y == 48;
                let (r, g, b) = if on_seam_col || on_seam_row {
                    (245, 220, 40)
                } else {
                    (
                        ((x * 255) / img_w) as u8,
                        ((y * 255) / img_h) as u8,
                        (((x + y) * 180) / (img_w + img_h)) as u8,
                    )
                };
                let a = if y >= 72 && (80..128).contains(&x) {
                    160
                } else {
                    255
                };
                rgba_img.extend_from_slice(&[r, g, b, a]);
            }
        }

        let cases = [
            ("1to1_panned", 1.0f32, [-24.0f32, -10.0], true, 0u8),
            ("bilinear_zoomed_in", 2.5f32, [15.0f32, -12.0], true, 1u8),
            ("catmull_zoomed_out", 0.6f32, [0.0f32, 0.0], true, 2u8),
        ];

        for (label, zoom, pan_offset, smooth, max_tol) in cases {
            let mut single_state = UiState {
                fullscreen: true,
                active_path: Some(PathBuf::from("huge_panorama.png")),
                image_dimensions: Some((img_w, img_h)),
                zoom_mode: ZoomMode::Manual(zoom),
                viewport_pan_offset: pan_offset,
                ..Default::default()
            };
            let mut tiled_state = UiState {
                fullscreen: true,
                active_path: Some(PathBuf::from("huge_panorama.png")),
                image_dimensions: Some((img_w, img_h)),
                zoom_mode: ZoomMode::Manual(zoom),
                viewport_pan_offset: pan_offset,
                ..Default::default()
            };

            let xform = ViewportTransform {
                zoom,
                pan_offset,
                smooth,
                monochrome: false,
                ..ViewportTransform::default()
            };
            let (single_rgba, _, single_tiles) = render_offscreen_frame_with_max_dim(
                vp_w,
                vp_h,
                &mut single_state,
                Some((img_w, img_h, &rgba_img)),
                xform,
                None,
            );
            let (tiled_rgba, _, tiled_tiles) = render_offscreen_frame_with_max_dim(
                vp_w,
                vp_h,
                &mut tiled_state,
                Some((img_w, img_h, &rgba_img)),
                xform,
                Some(64),
            );
            assert_eq!(single_tiles, 0);
            assert_eq!(
                tiled_tiles, 8,
                "expected 4x2 tile grid for 160x96 at limit 64"
            );

            let max_diff = single_rgba
                .iter()
                .zip(tiled_rgba.iter())
                .map(|(&a, &b)| a.abs_diff(b))
                .max()
                .unwrap_or(0);
            assert!(
                max_diff <= max_tol,
                "{label}: tiled max_diff={max_diff} exceeded tolerance {max_tol}"
            );

            if label == "bilinear_zoomed_in" {
                maybe_dump_png("tiled_viewport", vp_w, vp_h, &tiled_rgba);
            }
        }

        // Overview zoom (zoom = 0.25 <= overview_scale 0.4) falls back cleanly to overview texture.
        let mut ov_state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("huge_panorama.png")),
            image_dimensions: Some((img_w, img_h)),
            zoom_mode: ZoomMode::Manual(0.25),
            ..Default::default()
        };
        let (ov_rgba, _, ov_tiles) = render_offscreen_frame_with_max_dim(
            vp_w,
            vp_h,
            &mut ov_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform {
                zoom: 0.25,
                pan_offset: [0.0, 0.0],
                smooth: true,
                monochrome: false,
                ..ViewportTransform::default()
            },
            Some(64),
        );
        assert_eq!(ov_tiles, 8);
        let center_idx = ((vp_h as usize / 2) * vp_w as usize + (vp_w as usize / 2)) * 4;
        assert!(ov_rgba[center_idx] > 20 || ov_rgba[center_idx + 1] > 20);
    }

    #[test]
    fn headless_render_wallpaper_modal() {
        use crate::platform::WallpaperStyle;
        use crate::ui::{WallpaperModalState, build_wallpaper_preview_image};

        let width = 1280u32;
        let height = 800u32;
        let img_w = 480u32;
        let img_h = 320u32;

        // Distinct framed test pattern: warm amber border, teal interior, bright coral center badge.
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                if x < 24 || y < 24 || x >= img_w - 24 || y >= img_h - 24 {
                    rgba_img.extend_from_slice(&[235, 165, 55, 255]);
                } else if (x.abs_diff(img_w / 2)) < 48 && (y.abs_diff(img_h / 2)) < 48 {
                    rgba_img.extend_from_slice(&[230, 80, 95, 255]);
                } else {
                    rgba_img.extend_from_slice(&[45, 175, 145, 255]);
                }
            }
        }
        let preview =
            build_wallpaper_preview_image(img_w, img_h, &rgba_img).expect("preview build failed");
        let desktop_bg = [24, 52, 86];

        let render_style = |style: WallpaperStyle, dump_name: &str| -> Vec<u8> {
            let mut state = UiState {
                source_label: Some(r"C:\Photos\Japan".to_owned()),
                active_path: Some(PathBuf::from(r"C:\Photos\Japan\IMG_0421.png")),
                display_name: Some("IMG_0421.png".to_owned()),
                entry_index: 3,
                entry_count: 24,
                image_dimensions: Some((img_w, img_h)),
                file_size: Some(842_120),
                format_name: Some("PNG"),
                wallpaper_modal: Some(WallpaperModalState::new(
                    style,
                    (img_w, img_h),
                    (1920, 1080),
                    desktop_bg,
                    Some(preview.clone()),
                )),
                ..Default::default()
            };
            let (rgba, _) = render_offscreen_frame(
                width,
                height,
                &mut state,
                Some((img_w, img_h, &rgba_img)),
                ViewportTransform::default(),
            );
            maybe_dump_png(dump_name, width, height, &rgba);
            rgba
        };

        let rgba_fill = render_style(WallpaperStyle::Fill, "wallpaper_modal_fill");
        let rgba_fit = render_style(WallpaperStyle::Fit, "wallpaper_modal_fit");
        let rgba_tile = render_style(WallpaperStyle::Tile, "wallpaper_modal_tile");
        let rgba_center = render_style(WallpaperStyle::Center, "wallpaper_modal_center");

        // Locate preview band roughly above modal center: verify Fit has desktop_bg pillarbox pixels
        // while Fill covers the screen with image pixels, and Tile repeats amber/teal across the frame.
        let count_matching = |rgba: &[u8], target: [u8; 3], tol: i16| -> usize {
            let mut hits = 0usize;
            for y in 200..470usize {
                for x in 420..860usize {
                    let i = (y * width as usize + x) * 4;
                    if (i16::from(rgba[i]) - i16::from(target[0])).abs() <= tol
                        && (i16::from(rgba[i + 1]) - i16::from(target[1])).abs() <= tol
                        && (i16::from(rgba[i + 2]) - i16::from(target[2])).abs() <= tol
                    {
                        hits += 1;
                    }
                }
            }
            hits
        };

        let fit_bg_hits = count_matching(&rgba_fit, desktop_bg, 6);
        let fill_bg_hits = count_matching(&rgba_fill, desktop_bg, 6);
        let center_bg_hits = count_matching(&rgba_center, desktop_bg, 6);
        let tile_amber_hits = count_matching(&rgba_tile, [235, 165, 55], 25);

        assert!(
            fit_bg_hits > 500,
            "expected desktop background pillarbox in Fit mode, got {fit_bg_hits} pixels"
        );
        assert_eq!(
            fill_bg_hits, 0,
            "Fill mode should cover the entire preview screen without desktop background"
        );
        assert!(
            center_bg_hits > fit_bg_hits,
            "Center mode for 480x320 on 1920x1080 should expose more desktop background ({center_bg_hits}) than Fit ({fit_bg_hits})"
        );
        assert!(
            tile_amber_hits > 1000,
            "Tile mode should repeat amber border across the preview, got {tile_amber_hits} pixels"
        );
    }

    #[test]
    fn headless_render_print_modal() {
        use crate::ops::{
            HorizontalAlign, PaperSize, PrintAlignment, PrintMarginsMm, PrintOrientation,
            PrintScaleMode, PrintSettings, PrintUnit, VerticalAlign,
        };
        use crate::platform::PrinterInfo;
        use crate::ui::{PrintModalState, build_wallpaper_preview_image};

        let width = 1280u32;
        let height = 800u32;
        let img_w = 600u32;
        let img_h = 400u32;

        // Distinct framed test pattern: amber border, teal interior, coral center badge.
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                if x < 26 || y < 26 || x >= img_w - 26 || y >= img_h - 26 {
                    rgba_img.extend_from_slice(&[235, 165, 55, 255]);
                } else if x.abs_diff(img_w / 2) < 56 && y.abs_diff(img_h / 2) < 56 {
                    rgba_img.extend_from_slice(&[230, 80, 95, 255]);
                } else {
                    rgba_img.extend_from_slice(&[45, 175, 145, 255]);
                }
            }
        }
        let preview =
            build_wallpaper_preview_image(img_w, img_h, &rgba_img).expect("preview build");

        let printers = vec![
            PrinterInfo {
                name: "Microsoft Print to PDF".to_owned(),
                is_default: true,
            },
            PrinterInfo {
                name: "Canon PIXMA Pro-200".to_owned(),
                is_default: false,
            },
        ];

        let render_case = |settings: PrintSettings, dump_name: &str| -> Vec<u8> {
            let mut state = UiState {
                source_label: Some(r"C:\Photos\Studio".to_owned()),
                active_path: Some(PathBuf::from(r"C:\Photos\Studio\sunset_042.png")),
                display_name: Some("sunset_042.png".to_owned()),
                entry_index: 2,
                entry_count: 15,
                image_dimensions: Some((img_w, img_h)),
                file_size: Some(1_240_500),
                format_name: Some("PNG"),
                print_modal: Some(PrintModalState::new(
                    printers.clone(),
                    settings,
                    (img_w, img_h),
                    "sunset_042.png".to_owned(),
                    Some(preview.clone()),
                )),
                ..Default::default()
            };
            let (rgba, _) = render_offscreen_frame(
                width,
                height,
                &mut state,
                Some((img_w, img_h, &rgba_img)),
                ViewportTransform::default(),
            );
            maybe_dump_png(dump_name, width, height, &rgba);
            rgba
        };

        let rgba_fit = render_case(
            PrintSettings {
                printer_name: "Microsoft Print to PDF".to_owned(),
                paper_size: PaperSize::A4,
                orientation: PrintOrientation::Landscape,
                margins_mm: PrintMarginsMm::uniform(12.7),
                scale_mode: PrintScaleMode::Fit,
                custom_scale_pct: 100.0,
                source_dpi: 96.0,
                alignment: PrintAlignment::CENTER,
                copies: 1,
                unit: PrintUnit::Millimeters,
            },
            "print_modal_fit_landscape",
        );

        let rgba_fill = render_case(
            PrintSettings {
                printer_name: "Microsoft Print to PDF".to_owned(),
                paper_size: PaperSize::Letter,
                orientation: PrintOrientation::Portrait,
                margins_mm: PrintMarginsMm::uniform(6.35),
                scale_mode: PrintScaleMode::Fill,
                custom_scale_pct: 100.0,
                source_dpi: 96.0,
                alignment: PrintAlignment::CENTER,
                copies: 2,
                unit: PrintUnit::Inches,
            },
            "print_modal_fill_portrait",
        );

        let rgba_custom = render_case(
            PrintSettings {
                printer_name: "Canon PIXMA Pro-200".to_owned(),
                paper_size: PaperSize::A4,
                orientation: PrintOrientation::Portrait,
                margins_mm: PrintMarginsMm::uniform(12.7),
                scale_mode: PrintScaleMode::CustomScale,
                custom_scale_pct: 60.0,
                source_dpi: 96.0,
                alignment: PrintAlignment::new(HorizontalAlign::Left, VerticalAlign::Top),
                copies: 1,
                unit: PrintUnit::Millimeters,
            },
            "print_modal_custom_scale",
        );

        // Inspect left preview stage region inside centered modal.
        let count_matching = |rgba: &[u8], target: [u8; 3], tol: i16| -> usize {
            let mut hits = 0usize;
            for y in 180..620usize {
                for x in 260..690usize {
                    let i = (y * width as usize + x) * 4;
                    if (i16::from(rgba[i]) - i16::from(target[0])).abs() <= tol
                        && (i16::from(rgba[i + 1]) - i16::from(target[1])).abs() <= tol
                        && (i16::from(rgba[i + 2]) - i16::from(target[2])).abs() <= tol
                    {
                        hits += 1;
                    }
                }
            }
            hits
        };

        let paper_white = [246u8, 247, 249];
        let teal = [45u8, 175, 145];

        let fit_paper = count_matching(&rgba_fit, paper_white, 10);
        let fit_teal = count_matching(&rgba_fit, teal, 20);
        let fill_teal = count_matching(&rgba_fill, teal, 20);
        let custom_paper = count_matching(&rgba_custom, paper_white, 10);
        let custom_teal = count_matching(&rgba_custom, teal, 20);

        assert!(
            fit_paper > 2000,
            "expected visible white paper margins in Fit mode, got {fit_paper}"
        );
        assert!(
            fit_teal > 4000,
            "expected rendered preview image on paper in Fit mode, got {fit_teal}"
        );
        assert!(
            fill_teal > custom_teal,
            "Fill mode ({fill_teal}) should cover more image pixels than 60% CustomScale ({custom_teal})"
        );
        assert!(
            custom_paper > fit_paper,
            "60% CustomScale ({custom_paper}) should expose more white paper than Fit ({fit_paper})"
        );
    }

    #[test]
    fn headless_color_adjust_gpu_matches_cpu_bake() {
        use crate::codec::DecodedFrame;
        use crate::ops::{ColorAdjustments, apply_color_adjustments_rgba};
        use crate::render::ZoomMode;
        use std::time::Duration;

        let vp_w = 64u32;
        let vp_h = 64u32;
        let img_w = 8u32;
        let img_h = 4u32;

        // Multi-color, neutral-gray, boundary, and transparent test pattern.
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        let swatches: [[u8; 4]; 8] = [
            [220, 60, 45, 255],
            [45, 195, 85, 255],
            [50, 110, 230, 255],
            [235, 200, 65, 255],
            [128, 128, 128, 255],
            [32, 32, 32, 255],
            [240, 240, 240, 255],
            [200, 100, 50, 0],
        ];
        for _y in 0..img_h {
            for x in 0..img_w {
                rgba_img.extend_from_slice(&swatches[x as usize]);
            }
        }
        let src_frame = DecodedFrame {
            width: img_w,
            height: img_h,
            rgba: rgba_img.clone(),
            delay: Duration::ZERO,
        };

        let presets = [
            (
                "tone",
                ColorAdjustments {
                    brightness: 18.0,
                    contrast: 28.0,
                    gamma: 1.35,
                    ..ColorAdjustments::IDENTITY
                },
            ),
            (
                "color",
                ColorAdjustments {
                    hue: 75.0,
                    saturation: 45.0,
                    ..ColorAdjustments::IDENTITY
                },
            ),
            (
                "rgb",
                ColorAdjustments {
                    red: 22.0,
                    green: -14.0,
                    blue: 30.0,
                    ..ColorAdjustments::IDENTITY
                },
            ),
            (
                "levels",
                ColorAdjustments {
                    levels_in_black: 24.0,
                    levels_midtone: 1.45,
                    levels_in_white: 220.0,
                    levels_out_black: 15.0,
                    levels_out_white: 240.0,
                    ..ColorAdjustments::IDENTITY
                },
            ),
            (
                "levels_inverted_output",
                ColorAdjustments {
                    levels_out_black: 240.0,
                    levels_out_white: 20.0,
                    ..ColorAdjustments::IDENTITY
                },
            ),
            (
                "combined",
                ColorAdjustments {
                    brightness: -8.0,
                    contrast: 20.0,
                    gamma: 0.85,
                    hue: -45.0,
                    saturation: 25.0,
                    red: 12.0,
                    green: 6.0,
                    blue: -10.0,
                    levels_in_black: 16.0,
                    levels_midtone: 1.2,
                    levels_in_white: 236.0,
                    levels_out_black: 8.0,
                    levels_out_white: 248.0,
                },
            ),
        ];

        for (label, adj) in presets {
            let cpu_baked = apply_color_adjustments_rgba(&src_frame, adj).expect("cpu bake");

            let mut state = UiState {
                fullscreen: true,
                active_path: Some(PathBuf::from("color_parity.png")),
                image_dimensions: Some((img_w, img_h)),
                zoom_mode: ZoomMode::ActualSize,
                ..Default::default()
            };
            let (gpu_rgba, vp_rect) = render_offscreen_frame(
                vp_w,
                vp_h,
                &mut state,
                Some((img_w, img_h, &rgba_img)),
                ViewportTransform {
                    zoom: 1.0,
                    pan_offset: [0.0, 0.0],
                    smooth: true,
                    monochrome: false,
                    color_adjust: adj,
                    spatial_filter: None,
                },
            );
            assert_eq!(vp_rect.width, vp_w);
            assert_eq!(vp_rect.height, vp_h);

            let ox = (vp_w - img_w) / 2;
            let oy = (vp_h - img_h) / 2;
            for y in 0..img_h {
                for x in 0..img_w {
                    let src_i = ((y * img_w + x) * 4) as usize;
                    let gpu_i = (((oy + y) * vp_w + (ox + x)) * 4) as usize;
                    let alpha = rgba_img[src_i + 3];
                    if alpha == 0 {
                        // Transparent texels should show checkerboard background, not source RGB.
                        assert!(
                            gpu_rgba[gpu_i] < 60
                                && gpu_rgba[gpu_i + 1] < 60
                                && gpu_rgba[gpu_i + 2] < 60,
                            "{label}: transparent pixel leaked color at ({x},{y}): {:?}",
                            &gpu_rgba[gpu_i..gpu_i + 4]
                        );
                        continue;
                    }
                    for ch in 0..3 {
                        let diff = gpu_rgba[gpu_i + ch].abs_diff(cpu_baked.rgba[src_i + ch]);
                        assert!(
                            diff <= 1,
                            "{label}: GPU vs CPU mismatch at ({x},{y}) ch {ch}: gpu={} cpu={}",
                            gpu_rgba[gpu_i + ch],
                            cpu_baked.rgba[src_i + ch]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn headless_render_color_adjust_panel() {
        use crate::ops::ColorAdjustments;
        use crate::render::ZoomMode;
        use crate::ui::ColorAdjustUiState;

        let width = 1280u32;
        let height = 800u32;
        let img_w = 480u32;
        let img_h = 320u32;

        // Colorful gradient & badge image so color/tone adjustments are visually obvious.
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let dx = x.abs_diff(img_w / 2);
                let dy = y.abs_diff(img_h / 2);
                let (r, g, b) = if dx < 54 && dy < 54 {
                    (230, 88, 72)
                } else {
                    (
                        ((x * 220) / img_w + 20) as u8,
                        ((y * 190) / img_h + 40) as u8,
                        (((img_w - x) * 200) / img_w + 35) as u8,
                    )
                };
                rgba_img.extend_from_slice(&[r, g, b, 255]);
            }
        }

        let adj = ColorAdjustments {
            brightness: 12.0,
            contrast: 24.0,
            gamma: 1.25,
            hue: 35.0,
            saturation: 30.0,
            red: 15.0,
            green: -5.0,
            blue: 10.0,
            levels_in_black: 18.0,
            levels_midtone: 1.30,
            levels_in_white: 235.0,
            levels_out_black: 8.0,
            levels_out_white: 248.0,
        };

        let mut baseline_state = UiState {
            source_label: Some(r"C:\Photos\Japan".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Japan\IMG_0421.png")),
            display_name: Some("IMG_0421.png".to_owned()),
            entry_index: 3,
            entry_count: 24,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(842_120),
            format_name: Some("PNG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            ..Default::default()
        };
        let (rgba_baseline, rect_baseline) = render_offscreen_frame(
            width,
            height,
            &mut baseline_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );

        let mut panel_state = UiState {
            source_label: Some(r"C:\Photos\Japan".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Japan\IMG_0421.png")),
            display_name: Some("IMG_0421.png".to_owned()),
            entry_index: 3,
            entry_count: 24,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(842_120),
            format_name: Some("PNG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            info_panel_open: true,
            color_adjust: Some(ColorAdjustUiState {
                params: adj,
                spatial_filter: None,
                compare_original: false,
            }),
            ..Default::default()
        };
        let (rgba_panel, rect_panel) = render_offscreen_frame(
            width,
            height,
            &mut panel_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform {
                color_adjust: adj,
                ..ViewportTransform::default()
            },
        );
        maybe_dump_png("color_adjust_mode", width, height, &rgba_panel);

        assert!(
            rect_panel.x >= 260 && rect_panel.x + rect_panel.width < width,
            "expected left Adjust panel and right Info panel to reserve space on both sides, got {rect_panel:?} vs {rect_baseline:?}"
        );

        // Center image pixel in viewport should reflect the live GPU color adjustment.
        let cx_base = rect_baseline.x + rect_baseline.width / 2;
        let cy_base = rect_baseline.y + rect_baseline.height / 2;
        let cx_panel = rect_panel.x + rect_panel.width / 2;
        let cy_panel = rect_panel.y + rect_panel.height / 2;
        let idx_base = ((cy_base * width + cx_base) * 4) as usize;
        let idx_panel = ((cy_panel * width + cx_panel) * 4) as usize;
        assert_ne!(
            &rgba_panel[idx_panel..idx_panel + 3],
            &rgba_baseline[idx_base..idx_base + 3],
            "expected live GPU color adjustments to alter center viewport pixel"
        );
    }

    #[test]
    fn headless_render_save_as_modal() {
        use crate::codec::{AnimatedFormat, SaveFormat, SaveOptions};
        use crate::render::ZoomMode;
        use crate::ui::SavePanelState;

        let width = 1280u32;
        let height = 800u32;
        let img_w = 512u32;
        let img_h = 340u32;

        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let dx = x.abs_diff(img_w / 2);
                let dy = y.abs_diff(img_h / 2);
                let (r, g, b) = if dx < 64 && dy < 64 {
                    (82, 188, 128)
                } else {
                    (
                        ((x * 180) / img_w + 30) as u8,
                        ((y * 160) / img_h + 45) as u8,
                        (((img_w - x) * 190) / img_w + 40) as u8,
                    )
                };
                rgba_img.extend_from_slice(&[r, g, b, 255]);
            }
        }

        let mut jpeg_state = UiState {
            source_label: Some(r"C:\Photos\Travel".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Travel\sunset_04.jpg")),
            display_name: Some("sunset_04.jpg".to_owned()),
            entry_index: 3,
            entry_count: 18,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(612_480),
            format_name: Some("JPEG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            info_panel_open: true,
            save_panel: Some(SavePanelState {
                title: "Save As",
                default_stem: "sunset_04".to_owned(),
                format: SaveFormat::Jpeg,
                options: SaveOptions {
                    jpeg_quality: 82,
                    jpeg_lossless: false,
                    ..SaveOptions::default()
                },
                image_dimensions: (img_w, img_h),
                has_alpha: false,
                original_file_size: Some(612_480),
                jpeg_lossless_eligible: true,
                anim_format: None,
                anim_frame_count: 1,
                save_animated: false,
                estimated_bytes: Some(168_942),
                estimating: false,
                estimate_error: None,
                used_lossless_jpeg: false,
                used_animated: false,
            }),
            ..Default::default()
        };
        let (rgba_jpeg, rect_jpeg) = render_offscreen_frame(
            width,
            height,
            &mut jpeg_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("save_modal_jpeg", width, height, &rgba_jpeg);

        // Info panel stays intact behind the modal (Save As no longer hijacks or closes it).
        assert!(
            rect_jpeg.width < width && rect_jpeg.width >= width - 340,
            "expected Info panel to remain open behind Save As modal, got {rect_jpeg:?}"
        );
        // Center of the screen contains the Save As modal chrome rather than the green sample square.
        let center_px = &rgba_jpeg[((height / 2 * width + width / 2) * 4) as usize..][..4];
        assert!(
            center_px[1] < 100,
            "expected Save As modal overlay at screen center, got {center_px:?}"
        );

        let mut webp_anim_state = UiState {
            source_label: Some(r"C:\Clips".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Clips\loop_demo.webp")),
            display_name: Some("loop_demo.webp".to_owned()),
            entry_index: 0,
            entry_count: 6,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(1_248_000),
            format_name: Some("WebP"),
            anim_frame_count: 24,
            anim_frame_index: 5,
            anim_playing: true,
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            save_panel: Some(SavePanelState {
                title: "Save As",
                default_stem: "loop_demo".to_owned(),
                format: SaveFormat::WebP,
                options: SaveOptions {
                    webp_lossless: false,
                    webp_quality: 75,
                    ..SaveOptions::default()
                },
                image_dimensions: (img_w, img_h),
                has_alpha: true,
                original_file_size: Some(1_248_000),
                jpeg_lossless_eligible: false,
                anim_format: Some(AnimatedFormat::WebP),
                anim_frame_count: 24,
                save_animated: true,
                estimated_bytes: Some(418_520),
                estimating: false,
                estimate_error: None,
                used_lossless_jpeg: false,
                used_animated: true,
            }),
            ..Default::default()
        };
        let (rgba_webp, rect_webp) = render_offscreen_frame(
            width,
            height,
            &mut webp_anim_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("save_modal_webp_anim", width, height, &rgba_webp);
        assert_eq!(rect_webp.width, width);
    }

    #[test]
    fn headless_spatial_filters_gpu_matches_cpu_bake() {
        use std::time::Duration;

        use crate::codec::DecodedFrame;
        use crate::ops::{SpatialFilter, apply_spatial_filter_rgba};
        use crate::render::ZoomMode;

        let vp_w = 64u32;
        let vp_h = 64u32;
        let img_w = 24u32;
        let img_h = 16u32;

        // Sharp step edges, color blocks, gradient, and transparent strip for full spatial parity.
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let px = if x >= img_w - 2 {
                    [200, 100, 50, 0]
                } else if x < 8 && y < 8 {
                    [220, 60, 45, 255]
                } else if (8..16).contains(&x) && y < 8 {
                    [45, 195, 85, 255]
                } else if y >= 8 && x < 12 {
                    [40, 100, 225, 255]
                } else {
                    let g = (40 + x * 8).min(240) as u8;
                    [g, g, g, 255]
                };
                rgba_img.extend_from_slice(&px);
            }
        }
        let src_frame = DecodedFrame {
            width: img_w,
            height: img_h,
            rgba: rgba_img.clone(),
            delay: Duration::ZERO,
        };

        let cases = [
            ("gaussian_blur", SpatialFilter::GaussianBlur { radius: 3.0 }),
            (
                "unsharp_mask",
                SpatialFilter::UnsharpMask {
                    amount: 140.0,
                    radius: 2.0,
                    threshold: 6,
                },
            ),
            (
                "edge_luma",
                SpatialFilter::EdgeDetect {
                    strength: 1.2,
                    blend: 100.0,
                    color: false,
                },
            ),
            (
                "edge_color",
                SpatialFilter::EdgeDetect {
                    strength: 1.0,
                    blend: 75.0,
                    color: true,
                },
            ),
            (
                "emboss",
                SpatialFilter::Emboss {
                    strength: 1.4,
                    angle_deg: 135.0,
                    blend: 100.0,
                },
            ),
        ];

        for (label, filter) in cases {
            let cpu_baked = apply_spatial_filter_rgba(&src_frame, filter).expect("cpu bake");

            let mut state = UiState {
                fullscreen: true,
                active_path: Some(PathBuf::from("spatial_parity.png")),
                image_dimensions: Some((img_w, img_h)),
                zoom_mode: ZoomMode::ActualSize,
                ..Default::default()
            };
            let (gpu_rgba, vp_rect) = render_offscreen_frame(
                vp_w,
                vp_h,
                &mut state,
                Some((img_w, img_h, &rgba_img)),
                ViewportTransform {
                    zoom: 1.0,
                    pan_offset: [0.0, 0.0],
                    smooth: true,
                    monochrome: false,
                    spatial_filter: Some(filter),
                    ..ViewportTransform::default()
                },
            );
            assert_eq!(vp_rect.width, vp_w);
            assert_eq!(vp_rect.height, vp_h);

            let ox = (vp_w - img_w) / 2;
            let oy = (vp_h - img_h) / 2;
            for y in 0..img_h {
                for x in 0..img_w {
                    let src_i = ((y * img_w + x) * 4) as usize;
                    let gpu_i = (((oy + y) * vp_w + (ox + x)) * 4) as usize;
                    let baked_a = cpu_baked.rgba[src_i + 3];
                    if baked_a < 255 {
                        continue;
                    }
                    for ch in 0..3 {
                        let diff = gpu_rgba[gpu_i + ch].abs_diff(cpu_baked.rgba[src_i + ch]);
                        assert!(
                            diff <= 2,
                            "{label}: GPU vs CPU mismatch at ({x},{y}) ch {ch}: gpu={} cpu={}",
                            gpu_rgba[gpu_i + ch],
                            cpu_baked.rgba[src_i + ch]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn headless_render_filter_panel_and_effects() {
        use crate::ops::{ColorAdjustments, SpatialFilter};
        use crate::render::ZoomMode;
        use crate::ui::ColorAdjustUiState;

        let width = 1280u32;
        let height = 800u32;
        let img_w = 480u32;
        let img_h = 320u32;

        // Geometric test scene with sharp edges, checker details, and color gradients.
        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let cx = x as i32 - (img_w as i32) / 2;
                let cy = y as i32 - (img_h as i32) / 2;
                let dist_sq = cx * cx + cy * cy;
                let (r, g, b) = if dist_sq < 56 * 56 {
                    if ((x / 12) + (y / 12)) % 2 == 0 {
                        (235, 95, 72)
                    } else {
                        (245, 200, 88)
                    }
                } else if x.abs_diff(img_w / 2) < 120 && y.abs_diff(img_h / 2) < 88 {
                    (46, 132, 198)
                } else {
                    (
                        ((x * 180) / img_w + 30) as u8,
                        ((y * 170) / img_h + 35) as u8,
                        (((img_w - x) * 160) / img_w + 45) as u8,
                    )
                };
                rgba_img.extend_from_slice(&[r, g, b, 255]);
            }
        }

        let make_state = |active: Option<SpatialFilter>| UiState {
            source_label: Some(r"C:\Photos\Studio".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Studio\DSC_1084.png")),
            display_name: Some("DSC_1084.png".to_owned()),
            entry_index: 1,
            entry_count: 16,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(612_400),
            format_name: Some("PNG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            color_adjust: active.map(|f| ColorAdjustUiState {
                params: ColorAdjustments::IDENTITY,
                spatial_filter: Some(f),
                compare_original: false,
            }),
            ..Default::default()
        };

        let mut base_state = make_state(None);
        let (rgba_base, rect_base) = render_offscreen_frame(
            width,
            height,
            &mut base_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );

        let previews = [
            (
                "filters_panel_blur",
                SpatialFilter::GaussianBlur { radius: 4.5 },
            ),
            (
                "filters_panel_sharpen",
                SpatialFilter::UnsharpMask {
                    amount: 160.0,
                    radius: 2.0,
                    threshold: 0,
                },
            ),
            (
                "filters_panel_edge",
                SpatialFilter::EdgeDetect {
                    strength: 1.3,
                    blend: 100.0,
                    color: false,
                },
            ),
            (
                "filters_panel_emboss",
                SpatialFilter::Emboss {
                    strength: 1.5,
                    angle_deg: 135.0,
                    blend: 100.0,
                },
            ),
        ];

        for (dump_name, filter) in previews {
            let mut state = make_state(Some(filter));
            let (rgba, rect) = render_offscreen_frame(
                width,
                height,
                &mut state,
                Some((img_w, img_h, &rgba_img)),
                ViewportTransform {
                    spatial_filter: Some(filter),
                    ..ViewportTransform::default()
                },
            );
            maybe_dump_png(dump_name, width, height, &rgba);
            assert!(
                rect.x >= 260 && rect.width < rect_base.width && rect.width >= width - 320,
                "{dump_name}: expected left Adjust panel to reserve space outside central_rect, got {rect:?} vs {rect_base:?}"
            );
            let cx_base = rect_base.x + rect_base.width / 2;
            let cy_base = rect_base.y + rect_base.height / 2;
            let cx = rect.x + rect.width / 2;
            let cy = rect.y + rect.height / 2;
            let idx_base = ((cy_base * width + cx_base) * 4) as usize;
            let idx = ((cy * width + cx) * 4) as usize;
            assert_ne!(
                &rgba[idx..idx + 3],
                &rgba_base[idx_base..idx_base + 3],
                "{dump_name}: expected live GPU filter to visibly change viewport pixels"
            );
        }
    }

    #[test]
    fn headless_render_qr_reader_panel() {
        use qrcode::{Color, EcLevel, QrCode};

        use crate::ops::scan_qr_codes_rgba;
        use crate::render::ZoomMode;
        use crate::ui::QrReaderUiState;

        let width = 1280u32;
        let height = 800u32;
        let img_w = 800u32;
        let img_h = 520u32;

        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                let r = (24 + (x * 16) / img_w) as u8;
                let g = (28 + (y * 18) / img_h) as u8;
                let b = 36u8;
                rgba_img.extend_from_slice(&[r, g, b, 255]);
            }
        }

        let blit_qr = |canvas: &mut [u8], data: &[u8], ox: u32, oy: u32, module_px: u32| {
            let code = QrCode::with_error_correction_level(data, EcLevel::M).expect("qr encode");
            let n = code.width() as u32;
            let quiet = 4u32;
            let side = (n + quiet * 2) * module_px;
            let colors = code.to_colors();
            for py in 0..side {
                for px in 0..side {
                    let mx = px / module_px;
                    let my = py / module_px;
                    let is_dark = if mx >= quiet && my >= quiet && mx < quiet + n && my < quiet + n
                    {
                        let qx = (mx - quiet) as usize;
                        let qy = (my - quiet) as usize;
                        colors[qy * n as usize + qx] == Color::Dark
                    } else {
                        false
                    };
                    let c = if is_dark {
                        [18u8, 20, 24, 255]
                    } else {
                        [244u8, 246, 250, 255]
                    };
                    let dx = ox + px;
                    let dy = oy + py;
                    if dx < img_w && dy < img_h {
                        let idx = ((dy * img_w + dx) * 4) as usize;
                        canvas[idx..idx + 4].copy_from_slice(&c);
                    }
                }
            }
        };

        blit_qr(
            &mut rgba_img,
            b"https://quicklime.example/release",
            70,
            110,
            6,
        );
        blit_qr(
            &mut rgba_img,
            b"WIFI:T:WPA;S:Studio_5G;P:correcthorsebatterystaple;;",
            430,
            130,
            6,
        );

        let detections = scan_qr_codes_rgba(img_w, img_h, &rgba_img);
        assert_eq!(detections.len(), 2, "expected 2 QR codes in sample image");

        let mut baseline_state = UiState {
            source_label: Some(r"C:\Photos\Cards".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Cards\qr_sheet.png")),
            display_name: Some("qr_sheet.png".to_owned()),
            entry_index: 1,
            entry_count: 8,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(182_400),
            format_name: Some("PNG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            ..Default::default()
        };
        let (_, rect_baseline) = render_offscreen_frame(
            width,
            height,
            &mut baseline_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );

        let mut qr_state = UiState {
            source_label: Some(r"C:\Photos\Cards".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Photos\Cards\qr_sheet.png")),
            display_name: Some("qr_sheet.png".to_owned()),
            entry_index: 1,
            entry_count: 8,
            image_dimensions: Some((img_w, img_h)),
            file_size: Some(182_400),
            format_name: Some("PNG"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            qr_reader: Some(QrReaderUiState {
                scanning: false,
                detections,
                selected_index: Some(0),
                hovered_index: None,
            }),
            ..Default::default()
        };
        let (rgba_panel, rect_panel) = render_offscreen_frame(
            width,
            height,
            &mut qr_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform::default(),
        );
        maybe_dump_png("qr_reader_mode", width, height, &rgba_panel);

        assert!(
            rect_panel.x == rect_baseline.x
                && rect_panel.width < rect_baseline.width
                && rect_panel.width >= width - 320,
            "expected right QR reader panel to reserve space outside central_rect, got {rect_panel:?} vs {rect_baseline:?}"
        );
    }

    #[test]
    fn headless_lazy_tiles_skip_overview_and_upload_only_visible_tiles() {
        use crate::render::ZoomMode;

        let vp_w = 120u32;
        let vp_h = 90u32;
        let img_w = 160u32;
        let img_h = 96u32;
        let rgba_img = [140u8, 190, 220, 255].repeat((img_w * img_h) as usize);

        let mut ov_state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("lazy_overview.png")),
            image_dimensions: Some((img_w, img_h)),
            zoom_mode: ZoomMode::Manual(0.25),
            ..Default::default()
        };
        let (_, _, ov_total, ov_loaded) = render_offscreen_frame_tiles_info(
            vp_w,
            vp_h,
            &mut ov_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform {
                zoom: 0.25,
                pan_offset: [0.0, 0.0],
                smooth: true,
                monochrome: false,
                ..ViewportTransform::default()
            },
            Some(64),
        );
        assert_eq!(ov_total, 8);
        assert_eq!(ov_loaded, 0, "overview zoom must not upload any tiles");

        // Zoomed into top-left corner so only 1 tile of the 4x2 grid is visible.
        let mut corner_state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("lazy_corner.png")),
            image_dimensions: Some((img_w, img_h)),
            zoom_mode: ZoomMode::Manual(3.0),
            viewport_pan_offset: [200.0, 120.0],
            ..Default::default()
        };
        let (_, _, corner_total, corner_loaded) = render_offscreen_frame_tiles_info(
            vp_w,
            vp_h,
            &mut corner_state,
            Some((img_w, img_h, &rgba_img)),
            ViewportTransform {
                zoom: 3.0,
                pan_offset: [200.0, 120.0],
                smooth: true,
                monochrome: false,
                ..ViewportTransform::default()
            },
            Some(64),
        );
        assert_eq!(corner_total, 8);
        assert!(
            corner_loaded > 0 && corner_loaded < corner_total,
            "expected only visible tiles to upload, got {corner_loaded}/{corner_total}"
        );
    }

    #[test]
    fn headless_tiled_nearest_neighbor_below_half_zoom_preserves_crisp_pixels() {
        use crate::render::ZoomMode;

        let vp_w = 320u32;
        let vp_h = 240u32;
        let img_w = 3072u32;
        let img_h = 1024u32;

        let mut rgba_img = Vec::with_capacity((img_w * img_h * 4) as usize);
        for y in 0..img_h {
            for x in 0..img_w {
                if ((x ^ y) & 1) == 0 {
                    rgba_img.extend_from_slice(&[0, 0, 0, 255]);
                } else {
                    rgba_img.extend_from_slice(&[255, 255, 255, 255]);
                }
            }
        }

        let xform = ViewportTransform {
            zoom: 0.40,
            pan_offset: [0.0, 0.0],
            smooth: false,
            monochrome: false,
            ..ViewportTransform::default()
        };
        let mut single_state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("nearest_single.png")),
            image_dimensions: Some((img_w, img_h)),
            zoom_mode: ZoomMode::Manual(0.40),
            smooth_scaling: false,
            ..Default::default()
        };
        let mut tiled_state = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("nearest_tiled.png")),
            image_dimensions: Some((img_w, img_h)),
            zoom_mode: ZoomMode::Manual(0.40),
            smooth_scaling: false,
            ..Default::default()
        };

        let (single_rgba, _, single_tiles) = render_offscreen_frame_with_max_dim(
            vp_w,
            vp_h,
            &mut single_state,
            Some((img_w, img_h, &rgba_img)),
            xform,
            None,
        );
        let (tiled_rgba, _, tiled_tiles) = render_offscreen_frame_with_max_dim(
            vp_w,
            vp_h,
            &mut tiled_state,
            Some((img_w, img_h, &rgba_img)),
            xform,
            Some(1056),
        );
        assert_eq!(single_tiles, 0);
        assert_eq!(tiled_tiles, 3);

        let max_diff = single_rgba
            .iter()
            .zip(tiled_rgba.iter())
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(
            max_diff <= 1,
            "nearest-neighbor tiled output below 50% zoom diverged from single texture: max_diff={max_diff}"
        );

        let mut black_count = 0usize;
        let mut white_count = 0usize;
        for px in tiled_rgba.as_chunks::<4>().0 {
            if px[0] == 0 && px[1] == 0 && px[2] == 0 {
                black_count += 1;
            } else if px[0] == 255 && px[1] == 255 && px[2] == 255 {
                white_count += 1;
            } else {
                panic!("found non-binary averaged pixel in nearest-neighbor output: {px:?}");
            }
        }
        assert!(black_count > 0 && white_count > 0);
        maybe_dump_png("tiled_nearest_below_half", vp_w, vp_h, &tiled_rgba);
    }

    #[test]
    fn headless_tiled_vram_budget_is_never_exceeded() {
        use crate::render::ZoomMode;

        let (device, queue) = create_headless_device();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let egui_ctx = egui::Context::default();
        ui::apply_theme(&egui_ctx);

        let render_pass_loop = |renderer: &mut FrameRenderer,
                                target_view: &wgpu::TextureView,
                                vp_w: u32,
                                vp_h: u32,
                                ui_state: &mut UiState,
                                xform: ViewportTransform|
         -> usize {
            let mut passes = 0usize;
            loop {
                passes += 1;
                let raw_input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::Vec2::new(vp_w as f32, vp_h as f32),
                    )),
                    ..Default::default()
                };
                let mut frame_output = None;
                let full_output = egui_ctx.run_ui(raw_input, |ui| {
                    frame_output = Some(ui::build_ui(ui, ui_state));
                });
                let ui_output = frame_output.expect("egui UI closure always executes");
                let ppp = full_output.pixels_per_point;
                let to_free =
                    renderer.apply_texture_updates(&device, &queue, full_output.textures_delta);
                let paint_jobs = egui_ctx.tessellate(full_output.shapes, ppp);
                let (_, needs_more) = renderer.render_into_view(
                    &device,
                    &queue,
                    target_view,
                    [vp_w, vp_h],
                    ppp,
                    ui_output.central_rect,
                    xform,
                    &paint_jobs,
                );
                renderer.free_textures(&to_free);
                if !needs_more || passes >= 8 {
                    assert!(!needs_more, "tile upload loop did not terminate");
                    break;
                }
            }
            passes
        };

        // Part A: tight budget smaller than all 8 visible tiles stays strictly within budget.
        let vp_w = 320u32;
        let vp_h = 240u32;
        let target_a = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vram_budget_a"),
            size: wgpu::Extent3d {
                width: vp_w,
                height: vp_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view_a = target_a.create_view(&wgpu::TextureViewDescriptor::default());

        let img_w = 160u32;
        let img_h = 96u32;
        let rgba_a: Vec<u8> = (0..(img_w * img_h))
            .flat_map(|i| [(i % 251) as u8, ((i / 160) * 2) as u8, 180, 255])
            .collect();

        let tight_budget = 50_000usize;
        let mut renderer_a = FrameRenderer::new(&device, &queue, format);
        renderer_a
            .viewport_mut()
            .set_max_texture_dim_override(Some(64));
        renderer_a
            .viewport_mut()
            .set_tile_vram_budget_override(Some(tight_budget));
        renderer_a
            .viewport_mut()
            .set_image(&device, &queue, img_w, img_h, &rgba_a)
            .expect("upload part A image");

        let mut state_a = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("vram_budget_a.png")),
            image_dimensions: Some((img_w, img_h)),
            zoom_mode: ZoomMode::Manual(1.0),
            smooth_scaling: false,
            ..Default::default()
        };
        let passes_a = render_pass_loop(
            &mut renderer_a,
            &view_a,
            vp_w,
            vp_h,
            &mut state_a,
            ViewportTransform {
                zoom: 1.0,
                pan_offset: [0.0, 0.0],
                smooth: false,
                monochrome: false,
                ..ViewportTransform::default()
            },
        );
        assert!(passes_a <= 4);
        assert!(renderer_a.viewport().loaded_tile_bytes() <= tight_budget);
        assert!(renderer_a.viewport().loaded_tile_count() > 0);
        assert!(renderer_a.viewport().loaded_tile_count() < 8);

        state_a.viewport_pan_offset = [40.0, 20.0];
        render_pass_loop(
            &mut renderer_a,
            &view_a,
            vp_w,
            vp_h,
            &mut state_a,
            ViewportTransform {
                zoom: 1.0,
                pan_offset: [40.0, 20.0],
                smooth: false,
                monochrome: false,
                ..ViewportTransform::default()
            },
        );
        assert!(renderer_a.viewport().loaded_tile_bytes() <= tight_budget);

        // Part B: smooth-mode LOD escalation fits all 3 visible tiles inside an 8 MiB budget.
        let vp_b_w = 1600u32;
        let vp_b_h = 560u32;
        let target_b = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vram_budget_b"),
            size: wgpu::Extent3d {
                width: vp_b_w,
                height: vp_b_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view_b = target_b.create_view(&wgpu::TextureViewDescriptor::default());

        let big_w = 3072u32;
        let big_h = 1024u32;
        let mut rgba_b = Vec::with_capacity((big_w * big_h * 4) as usize);
        for y in 0..big_h {
            for x in 0..big_w {
                rgba_b.extend_from_slice(&[
                    ((x * 255) / big_w) as u8,
                    ((y * 255) / big_h) as u8,
                    160,
                    255,
                ]);
            }
        }

        let lod_budget = 8 * 1024 * 1024;
        let mut renderer_b = FrameRenderer::new(&device, &queue, format);
        renderer_b
            .viewport_mut()
            .set_max_texture_dim_override(Some(1056));
        renderer_b
            .viewport_mut()
            .set_tile_vram_budget_override(Some(lod_budget));
        renderer_b
            .viewport_mut()
            .set_image(&device, &queue, big_w, big_h, &rgba_b)
            .expect("upload part B image");

        let mut state_b = UiState {
            fullscreen: true,
            active_path: Some(PathBuf::from("vram_budget_b.png")),
            image_dimensions: Some((big_w, big_h)),
            zoom_mode: ZoomMode::Manual(0.55),
            smooth_scaling: true,
            ..Default::default()
        };
        render_pass_loop(
            &mut renderer_b,
            &view_b,
            vp_b_w,
            vp_b_h,
            &mut state_b,
            ViewportTransform {
                zoom: 0.55,
                pan_offset: [0.0, 0.0],
                smooth: true,
                monochrome: false,
                ..ViewportTransform::default()
            },
        );
        assert_eq!(renderer_b.viewport().loaded_tile_count(), 3);
        assert!(renderer_b.viewport().loaded_tile_bytes() <= lod_budget);

        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = (vp_b_w * 4).div_ceil(align) * align;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vram_budget_readback"),
            size: u64::from(padded_row) * u64::from(vp_b_h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("vram_budget_copy"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_b,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(vp_b_h),
                },
            },
            wgpu::Extent3d {
                width: vp_b_w,
                height: vp_b_h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().expect("map").expect("map ok");
        let mapped = slice.get_mapped_range().expect("mapped range");
        let mut rgba_out = Vec::with_capacity((vp_b_w * vp_b_h * 4) as usize);
        for row in 0..vp_b_h as usize {
            let start = row * padded_row as usize;
            rgba_out.extend_from_slice(&mapped[start..start + (vp_b_w * 4) as usize]);
        }
        drop(mapped);
        readback.unmap();
        maybe_dump_png("tiled_vram_budget", vp_b_w, vp_b_h, &rgba_out);
    }

    #[test]
    #[ignore = "requires QUICKLIME_LARGE_TEST_PATH pointing to a large image on disk"]
    fn headless_large_jpeg_bench_and_render() {
        use std::sync::Arc;
        use std::time::Instant;

        use crate::render::ZoomMode;
        use crate::render::viewport::compute_effective_zoom;

        let path = std::env::var("QUICKLIME_LARGE_TEST_PATH")
            .expect("set QUICKLIME_LARGE_TEST_PATH to run large image benchmark");
        let bytes = std::fs::read(&path).expect("read large test image");

        let t_dec = Instant::now();
        let decoded = crate::codec::decode_bytes(&bytes, Some("jpg")).expect("decode large JPEG");
        let dec_elapsed = t_dec.elapsed();
        let frame = Arc::clone(&decoded.frames[0]);
        let ov = decoded
            .overview
            .as_ref()
            .expect("tiled image must have precomputed overview");
        println!(
            "decode_bytes: {:?}, format={}, dims={}x{}, overview={}x{}",
            dec_elapsed, decoded.format_name, frame.width, frame.height, ov.width, ov.height
        );

        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .expect("acquire wgpu adapter");
        let limits = wgpu::Limits {
            max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d.min(16_384),
            ..wgpu::Limits::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("large_jpeg_bench_device"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .expect("create wgpu device");

        let vp_w = 1280u32;
        let vp_h = 800u32;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("large_bench_target"),
            size: wgpu::Extent3d {
                width: vp_w,
                height: vp_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let egui_ctx = egui::Context::default();
        ui::apply_theme(&egui_ctx);
        let mut renderer = FrameRenderer::new(&device, &queue, format);

        let t_set = Instant::now();
        renderer
            .viewport_mut()
            .set_image_frame(
                &device,
                &queue,
                Arc::clone(&frame),
                decoded.overview.clone(),
            )
            .expect("set_image_frame failed");
        let set_elapsed = t_set.elapsed();
        println!(
            "set_image_frame: {:?}, virtual_tiles={}",
            set_elapsed,
            renderer.viewport_mut().tile_count()
        );
        assert!(
            set_elapsed.as_secs_f32() < 1.0,
            "set_image_frame took too long: {set_elapsed:?}"
        );

        let mut render_case = |label: &str, zoom: f32, zoom_mode: ZoomMode| {
            let mut state = UiState {
                fullscreen: true,
                active_path: Some(PathBuf::from(&path)),
                image_dimensions: Some((frame.width, frame.height)),
                zoom_mode,
                ..Default::default()
            };
            let xform = ViewportTransform {
                zoom,
                pan_offset: [0.0, 0.0],
                smooth: true,
                monochrome: false,
                ..ViewportTransform::default()
            };
            let t_ren = Instant::now();
            let mut passes = 0u32;
            loop {
                passes += 1;
                let raw_input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::Vec2::new(vp_w as f32, vp_h as f32),
                    )),
                    ..Default::default()
                };
                let mut frame_output = None;
                let full_output = egui_ctx.run_ui(raw_input, |ui| {
                    frame_output = Some(ui::build_ui(ui, &mut state));
                });
                let ui_output = frame_output.expect("egui");
                let ppp = full_output.pixels_per_point;
                let to_free =
                    renderer.apply_texture_updates(&device, &queue, full_output.textures_delta);
                let paint_jobs = egui_ctx.tessellate(full_output.shapes, ppp);
                let (_, needs_more) = renderer.render_into_view(
                    &device,
                    &queue,
                    &target_view,
                    [vp_w, vp_h],
                    ppp,
                    ui_output.central_rect,
                    xform,
                    &paint_jobs,
                );
                renderer.free_textures(&to_free);
                if !needs_more || passes >= 16 {
                    break;
                }
            }
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            println!(
                "render[{label}]: {:?} ({passes} passes), loaded_tiles={}",
                t_ren.elapsed(),
                renderer.viewport_mut().loaded_tile_count()
            );

            // Readback & dump PNG if QUICKLIME_DUMP_DIR is set.
            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let padded_row = (vp_w * 4).div_ceil(align) * align;
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("large_bench_readback"),
                size: u64::from(padded_row) * u64::from(vp_h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("large_bench_copy"),
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &target_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded_row),
                        rows_per_image: Some(vp_h),
                    },
                },
                wgpu::Extent3d {
                    width: vp_w,
                    height: vp_h,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit(std::iter::once(encoder.finish()));
            let slice = readback.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            rx.recv().expect("map").expect("map ok");
            let data = slice.get_mapped_range().expect("mapped range");
            let mut rgba = Vec::with_capacity((vp_w * vp_h * 4) as usize);
            for row in 0..vp_h as usize {
                let start = row * padded_row as usize;
                rgba.extend_from_slice(&data[start..start + (vp_w * 4) as usize]);
            }
            drop(data);
            readback.unmap();
            maybe_dump_png(label, vp_w, vp_h, &rgba);
            renderer.viewport_mut().loaded_tile_count()
        };

        let shrink_zoom = compute_effective_zoom(
            ZoomMode::ShrinkToFit,
            [frame.width, frame.height],
            [vp_w, vp_h],
        );
        let shrink_loaded = render_case("large_jpeg_shrink", shrink_zoom, ZoomMode::ShrinkToFit);
        assert_eq!(shrink_loaded, 0);

        let lod4_loaded = render_case("large_jpeg_lod4", 0.20, ZoomMode::Manual(0.20));
        assert!(lod4_loaded > 0 && lod4_loaded <= 20);

        let one_to_one_loaded = render_case("large_jpeg_1to1", 1.0, ZoomMode::ActualSize);
        assert!(one_to_one_loaded - lod4_loaded <= 4);
    }

    #[test]
    fn headless_render_svg_zoom_rerasterization_sharpness() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="120" viewBox="0 0 160 120">
            <rect width="160" height="120" fill="#18202c"/>
            <polygon points="0,120 160,0 160,120" fill="#eef4ff"/>
            <circle cx="80" cy="60" r="34" fill="none" stroke="#ff5a36" stroke-width="2.5"/>
            <circle cx="80" cy="60" r="22" fill="rgb(32, 180, 145)" fill-opacity="0.78"/>
            <polygon points="80,32 86,52 107,52 90,64 96,84 80,72 64,84 70,64 53,52 74,52" fill="#101826"/>
            <line x1="20" y1="15" x2="140" y2="105" stroke="#ffd447" stroke-width="1.2"/>
            <text x="58" y="106" font-family="Segoe UI, Arial, sans-serif" font-size="14" font-weight="bold" fill="#101826">SVG 8x</text>
        </svg>"##;

        let decoded = crate::codec::decode_bytes(svg, Some("svg")).expect("decode test SVG");
        let base_frame = std::sync::Arc::clone(&decoded.frames[0]);
        let svg_source = decoded.svg.expect("retained SVG vector source");
        assert_eq!(svg_source.base_size(), [160, 120]);

        let width = 1280u32;
        let height = 800u32;
        let zoom = 8.0f32;
        let transform = ViewportTransform {
            zoom,
            pan_offset: [0.0, 0.0],
            smooth: true,
            monochrome: false,
            ..ViewportTransform::default()
        };

        let (device, queue) = create_headless_device();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("svg_zoom_offscreen_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let egui_ctx = egui::Context::default();
        ui::apply_theme(&egui_ctx);
        let mut renderer = FrameRenderer::new(&device, &queue, format);
        renderer
            .viewport_mut()
            .set_image_frame(&device, &queue, std::sync::Arc::clone(&base_frame), None)
            .expect("upload base SVG frame");

        let render_and_readback = |renderer: &mut FrameRenderer,
                                   state: &mut UiState|
         -> (Vec<u8>, crate::render::ViewportRect) {
            let mut last_rect = crate::render::ViewportRect::default();
            for _ in 0..2 {
                let raw_input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::Vec2::new(width as f32, height as f32),
                    )),
                    ..Default::default()
                };
                let mut frame_output = None;
                let full_output = egui_ctx.run_ui(raw_input, |ui| {
                    frame_output = Some(ui::build_ui(ui, state));
                });
                let ui_output = frame_output.expect("egui closure runs");
                let ppp = full_output.pixels_per_point;
                let to_free =
                    renderer.apply_texture_updates(&device, &queue, full_output.textures_delta);
                let paint_jobs = egui_ctx.tessellate(full_output.shapes, ppp);
                let (rect, _) = renderer.render_into_view(
                    &device,
                    &queue,
                    &target_view,
                    [width, height],
                    ppp,
                    ui_output.central_rect,
                    transform,
                    &paint_jobs,
                );
                last_rect = rect;
                renderer.free_textures(&to_free);
            }

            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let padded_row = (width * 4).div_ceil(align) * align;
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("svg_zoom_readback"),
                size: u64::from(padded_row) * u64::from(height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("svg_zoom_copy"),
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &target_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded_row),
                        rows_per_image: Some(height),
                    },
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit(std::iter::once(encoder.finish()));
            let slice = readback.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll device");
            rx.recv().expect("map recv").expect("map ok");
            let mapped = slice.get_mapped_range().expect("mapped range");
            let mut rgba = Vec::with_capacity((width * height * 4) as usize);
            for row in 0..height as usize {
                let start = row * padded_row as usize;
                rgba.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
            }
            drop(mapped);
            readback.unmap();
            (rgba, last_rect)
        };

        let mut ui_state = UiState {
            active_path: Some(PathBuf::from(r"C:\Vectors\sharp_emblem.svg")),
            display_name: Some("sharp_emblem.svg".to_owned()),
            entry_index: 0,
            entry_count: 1,
            image_dimensions: Some((base_frame.width, base_frame.height)),
            format_name: Some("SVG"),
            zoom_mode: crate::render::ZoomMode::Manual(zoom),
            zoom_percent: zoom * 100.0,
            ..Default::default()
        };

        // 1. Render upscaled base raster without vector detail.
        assert!(!renderer.viewport().has_vector_detail());
        let (base_rgba, rect) = render_and_readback(&mut renderer, &mut ui_state);
        maybe_dump_png("svg_zoom_8x_base_upscaled", width, height, &base_rgba);

        // 2. Plan and rasterize the zoomed viewport region from SvgVectorSource and upload it.
        let region = crate::codec::compute_svg_zoom_region(
            svg_source.base_size(),
            [rect.width, rect.height],
            transform.pan_offset,
            transform.zoom,
            transform.smooth,
            device.limits().max_texture_dimension_2d,
        )
        .expect("svg zoom region");
        let raster = svg_source
            .rasterize_region(region)
            .expect("svg region rasterize");
        renderer
            .viewport_mut()
            .set_vector_detail(
                &device,
                &queue,
                raster.region.origin,
                raster.region.size,
                raster.region.tex_size[0],
                raster.region.tex_size[1],
                &raster.rgba,
            )
            .expect("upload vector detail");
        assert!(renderer.viewport().has_vector_detail());

        let (vector_rgba, _) = render_and_readback(&mut renderer, &mut ui_state);
        maybe_dump_png("svg_zoom_8x_vector_crisp", width, height, &vector_rgba);

        // Measure edge sharpness across the high-contrast diagonal near the upper-right of the viewport
        // (well outside the center emblem, where #18202c meets #eef4ff cleanly).
        let sample_row = rect.y + rect.height / 5;
        let x_start = rect.x + rect.width / 2;
        let x_end = rect.x + rect.width - 40;
        let max_horizontal_step = |fb: &[u8]| -> i32 {
            let mut max_diff = 0i32;
            for x in x_start..x_end {
                let i0 = ((sample_row * width + x) * 4) as usize;
                let i1 = ((sample_row * width + x + 1) * 4) as usize;
                let diff = (i32::from(fb[i1]) - i32::from(fb[i0])).abs();
                max_diff = max_diff.max(diff);
            }
            max_diff
        };
        let base_peak_grad = max_horizontal_step(&base_rgba);
        let vector_peak_grad = max_horizontal_step(&vector_rgba);
        assert!(
            vector_peak_grad > base_peak_grad * 2,
            "expected zoomed vector detail edge gradient ({vector_peak_grad}) to be >2x sharper than upscaled base raster ({base_peak_grad})"
        );

        // 3. Clearing or replacing the base frame removes vector_detail cleanly (no stale overlay).
        renderer.viewport_mut().clear_vector_detail();
        assert!(!renderer.viewport().has_vector_detail());

        renderer
            .viewport_mut()
            .set_vector_detail(
                &device,
                &queue,
                raster.region.origin,
                raster.region.size,
                raster.region.tex_size[0],
                raster.region.tex_size[1],
                &raster.rgba,
            )
            .expect("re-upload vector detail");
        assert!(renderer.viewport().has_vector_detail());
        renderer
            .viewport_mut()
            .set_image_frame(&device, &queue, base_frame, None)
            .expect("replace base frame");
        assert!(
            !renderer.viewport().has_vector_detail(),
            "set_image_frame must clear any prior vector detail overlay"
        );
    }

    #[test]
    fn headless_render_video_player_chrome() {
        use crate::render::ZoomMode;
        use crate::ui::VideoUiState;

        let width = 1280u32;
        let height = 800u32;
        let vid_w = 640u32;
        let vid_h = 360u32;

        let mut frame_rgba = Vec::with_capacity((vid_w * vid_h * 4) as usize);
        for y in 0..vid_h {
            for x in 0..vid_w {
                let in_badge = x.abs_diff(vid_w / 2) < 42 && y.abs_diff(vid_h / 2) < 42;
                let (r, g, b) = if in_badge {
                    (235, 185, 65)
                } else {
                    (
                        ((x * 180) / vid_w + 30) as u8,
                        ((y * 160) / vid_h + 45) as u8,
                        145,
                    )
                };
                frame_rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }

        let (device, queue) = create_headless_device();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen_video_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let egui_ctx = egui::Context::default();
        ui::apply_theme(&egui_ctx);

        let mut initial_red = Vec::with_capacity((vid_w * vid_h * 4) as usize);
        for _ in 0..(vid_w * vid_h) {
            initial_red.extend_from_slice(&[220, 30, 30, 255]);
        }
        let mut renderer = FrameRenderer::new(&device, &queue, format);
        renderer
            .viewport_mut()
            .update_video_frame(&device, &queue, vid_w, vid_h, &initial_red)
            .expect("upload initial video frame");
        // Exercise texture reuse path with a distinct frame color.
        renderer
            .viewport_mut()
            .update_video_frame(&device, &queue, vid_w, vid_h, &frame_rgba)
            .expect("reuse video frame texture");

        let mut state = UiState {
            source_label: Some(r"C:\Videos\Trip".to_owned()),
            active_path: Some(PathBuf::from(r"C:\Videos\Trip\sunset_timelapse.mp4")),
            display_name: Some("sunset_timelapse.mp4".to_owned()),
            entry_index: 1,
            entry_count: 8,
            image_dimensions: Some((vid_w, vid_h)),
            file_size: Some(4_820_512),
            format_name: Some("MP4"),
            info_panel_open: true,
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            video: Some(VideoUiState {
                playing: true,
                ended: false,
                looping: true,
                muted: false,
                volume: 0.72,
                current_time: 18.4,
                duration: 45.0,
                has_audio: true,
                scrub_preview: None,
                last_scrub_seek_at: None,
            }),
            ..Default::default()
        };

        let mut last_rect = crate::render::ViewportRect::default();
        for _ in 0..2 {
            let raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width as f32, height as f32),
                )),
                ..Default::default()
            };
            let mut frame_output = None;
            let full_output = egui_ctx.run_ui(raw_input, |ui| {
                frame_output = Some(ui::build_ui(ui, &mut state));
            });
            let ui_output = frame_output.expect("egui UI closure always executes");
            let delta = renderer.apply_texture_updates(&device, &queue, full_output.textures_delta);
            let paint_jobs = egui_ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
            let (rect, _) = renderer.render_into_view(
                &device,
                &queue,
                &target_view,
                [width, height],
                full_output.pixels_per_point,
                ui_output.central_rect,
                ViewportTransform::default(),
                &paint_jobs,
            );
            last_rect = rect;
            renderer.free_textures(&delta);
        }

        let bytes_per_pixel = 4u32;
        let unpadded_row_bytes = width * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row_bytes = unpadded_row_bytes.div_ceil(align) * align;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen_video_readback"),
            size: u64::from(padded_row_bytes) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offscreen_video_copy_encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let mapped = slice.get_mapped_range().expect("map readback buffer");
        let mut rgba = Vec::with_capacity((unpadded_row_bytes * height) as usize);
        for row in 0..height as usize {
            let start = row * padded_row_bytes as usize;
            let end = start + unpadded_row_bytes as usize;
            rgba.extend_from_slice(&mapped[start..end]);
        }
        drop(mapped);
        readback.unmap();

        maybe_dump_png("video_player_mode", width, height, &rgba);

        let center_x = last_rect.x + last_rect.width / 2;
        let center_y = last_rect.y + last_rect.height / 2;
        let center_idx = ((center_y * width + center_x) * 4) as usize;
        let center_px = &rgba[center_idx..center_idx + 4];
        assert!(
            center_px[0] > 180 && center_px[1] > 140,
            "expected second video upload amber badge at center instead of initial red frame, got {center_px:?}"
        );

        // Top toolbar (40px), bottom video bar (36px) + status bar (32px), and Info panel reserve unobstructed space.
        assert_eq!(last_rect.y, 40);
        assert!(
            last_rect.height <= height - 40 - 36 - 32 + 2,
            "expected central_rect height to exclude top_bar + video_bar + status_bar, got {last_rect:?}"
        );
        assert!(
            last_rect.width < width - 180,
            "expected Info panel to reserve space on the right, got {last_rect:?}"
        );
    }

    #[test]
    fn headless_render_large_video_gate_card() {
        use crate::render::ZoomMode;
        use crate::ui::VideoGateState;

        let width = 1280u32;
        let height = 800u32;
        let (device, queue) = create_headless_device();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen_video_gate_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let egui_ctx = egui::Context::default();
        ui::apply_theme(&egui_ctx);
        let mut renderer = FrameRenderer::new(&device, &queue, format);

        let mut state = UiState {
            source_label: Some(r"D:\Movies".to_owned()),
            active_path: Some(PathBuf::from(r"D:\Movies\Sample.2160p.HDR.HEVC.mkv")),
            display_name: Some("Sample.2160p.HDR.HEVC.mkv".to_owned()),
            entry_index: 0,
            entry_count: 4,
            file_size: Some(6_442_450_944),
            format_name: Some("MKV"),
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            video_gate: Some(VideoGateState {
                display_name: "Sample.2160p.HDR.HEVC.mkv".to_owned(),
                byte_size: 6_442_450_944,
                format_name: "MKV",
                threshold_mb: 500,
                can_open_external: true,
            }),
            ..Default::default()
        };

        let mut last_rect = crate::render::ViewportRect::default();
        for _ in 0..2 {
            let raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width as f32, height as f32),
                )),
                ..Default::default()
            };
            let mut frame_output = None;
            let full_output = egui_ctx.run_ui(raw_input, |ui| {
                frame_output = Some(ui::build_ui(ui, &mut state));
            });
            let ui_output = frame_output.expect("egui UI closure always executes");
            let delta = renderer.apply_texture_updates(&device, &queue, full_output.textures_delta);
            let paint_jobs = egui_ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
            let (rect, _) = renderer.render_into_view(
                &device,
                &queue,
                &target_view,
                [width, height],
                full_output.pixels_per_point,
                ui_output.central_rect,
                ViewportTransform::default(),
                &paint_jobs,
            );
            last_rect = rect;
            renderer.free_textures(&delta);
        }

        let bytes_per_pixel = 4u32;
        let unpadded_row_bytes = width * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row_bytes = unpadded_row_bytes.div_ceil(align) * align;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen_video_gate_readback"),
            size: u64::from(padded_row_bytes) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offscreen_video_gate_copy_encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let mapped = slice.get_mapped_range().expect("map readback buffer");
        let mut rgba = Vec::with_capacity((unpadded_row_bytes * height) as usize);
        for row in 0..height as usize {
            let start = row * padded_row_bytes as usize;
            let end = start + unpadded_row_bytes as usize;
            rgba.extend_from_slice(&mapped[start..end]);
        }
        drop(mapped);
        readback.unmap();

        maybe_dump_png("video_gate_card", width, height, &rgba);
        assert_eq!(last_rect.y, 40);
        // Verify card surface is painted over the backdrop at viewport center.
        let center_idx = (((height / 2) * width + (width / 2)) * 4) as usize;
        assert!(
            rgba[center_idx] > 18 || rgba[center_idx + 1] > 18 || rgba[center_idx + 2] > 22,
            "expected video gate card surface near viewport center, got {:?}",
            &rgba[center_idx..center_idx + 4]
        );
    }

    #[test]
    fn headless_render_settings_modal_tabs() {
        use crate::settings::{KeyBinding, Settings, ShortcutAction, keybindings::KeyToken};
        use crate::ui::{
            SettingsModalState, SettingsTab, ShortcutCaptureTarget, ShortcutConflictPrompt,
        };

        let sample_w = 640u32;
        let sample_h = 400u32;
        let mut sample_rgba = vec![0u8; (sample_w * sample_h * 4) as usize];
        for y in 0..sample_h {
            for x in 0..sample_w {
                let i = ((y * sample_w + x) * 4) as usize;
                sample_rgba[i] = ((x * 255) / sample_w) as u8;
                sample_rgba[i + 1] = ((y * 255) / sample_h) as u8;
                sample_rgba[i + 2] = 160;
                sample_rgba[i + 3] = 255;
            }
        }

        let mut settings = Settings {
            single_instance: true,
            video_volume: 0.65,
            ..Settings::default()
        };
        settings.keybindings.assign_binding(
            ShortcutAction::ToggleSmooth,
            Some(0),
            KeyBinding::ctrl(KeyToken::Char('k')),
        );

        let tabs = [
            (SettingsTab::General, "settings_modal_general", None, None),
            (SettingsTab::Video, "settings_modal_video", None, None),
            (
                SettingsTab::Shortcuts,
                "settings_modal_shortcuts",
                Some(ShortcutCaptureTarget {
                    action: ShortcutAction::ZoomIn,
                    slot_index: Some(0),
                }),
                None,
            ),
            (
                SettingsTab::Shortcuts,
                "settings_modal_shortcuts_conflict",
                None,
                Some(ShortcutConflictPrompt {
                    target: ShortcutCaptureTarget {
                        action: ShortcutAction::ToggleSmooth,
                        slot_index: Some(0),
                    },
                    binding: KeyBinding::ctrl(KeyToken::Char('s')),
                    conflicts: vec![ShortcutAction::Save],
                }),
            ),
        ];

        // Measure the modal's exact outer bounds (top, bottom, left, right) so every tab matches.
        let measure_modal_bounds = |rgba: &[u8]| -> (u32, u32, u32, u32) {
            let mut top = None;
            let mut bottom = None;
            for y in 44..760u32 {
                let idx = ((y * 1280 + 640) * 4) as usize;
                let (r, g, b) = (rgba[idx], rgba[idx + 1], rgba[idx + 2]);
                if r >= 48 && g >= 52 && b >= 64 {
                    if top.is_none() {
                        top = Some(y);
                    }
                    bottom = Some(y);
                }
            }
            let mut left = None;
            let mut right = None;
            for x in 100..1180u32 {
                let idx = ((400 * 1280 + x) * 4) as usize;
                let (r, g, b) = (rgba[idx], rgba[idx + 1], rgba[idx + 2]);
                if r >= 48 && g >= 52 && b >= 64 {
                    if left.is_none() {
                        left = Some(x);
                    }
                    right = Some(x);
                }
            }
            (
                top.expect("modal top border"),
                bottom.expect("modal bottom border"),
                left.expect("modal left border"),
                right.expect("modal right border"),
            )
        };

        let mut baseline_bounds: Option<(u32, u32, u32, u32)> = None;
        for (tab, frame_name, capturing, conflict) in tabs {
            let mut modal = SettingsModalState::new(
                settings.clone(),
                Some(PathBuf::from(
                    r"C:\Users\Tim\AppData\Roaming\Quicklime\quicklime.toml",
                )),
                false,
                None,
            );
            modal.tab = tab;
            modal.capturing = capturing;
            modal.conflict_prompt = conflict;

            let mut state = UiState {
                source_label: Some(r"C:\Photos".to_owned()),
                active_path: Some(PathBuf::from(r"C:\Photos\sunset.png")),
                display_name: Some("sunset.png".to_owned()),
                entry_index: 2,
                entry_count: 14,
                image_dimensions: Some((sample_w, sample_h)),
                file_size: Some(420_000),
                format_name: Some("PNG"),
                keybindings: settings.keybindings.clone(),
                settings_modal: Some(modal),
                ..Default::default()
            };

            let (rgba, rect) = render_offscreen_frame(
                1280,
                800,
                &mut state,
                Some((sample_w, sample_h, &sample_rgba)),
                ViewportTransform::default(),
            );
            maybe_dump_png(frame_name, 1280, 800, &rgba);
            assert_eq!(rect.y, 40);

            let bounds = measure_modal_bounds(&rgba);
            if let Some(expected) = baseline_bounds {
                assert_eq!(
                    bounds, expected,
                    "settings modal bounds shifted on {frame_name}: got {bounds:?}, expected {expected:?}"
                );
            } else {
                baseline_bounds = Some(bounds);
            }
        }
    }
}
