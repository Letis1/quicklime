use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::settings::{self, Settings, WindowRect};

use super::QuicklimeApp;

pub(super) struct SettingsState {
    pub(super) path: Option<PathBuf>,
    pub(super) current: Settings,
    pub(super) last_saved: Settings,
    pub(super) dirty_at: Option<Instant>,
    pub(super) load_error: Option<String>,
    pub(super) save_warned: bool,
}

impl SettingsState {
    pub(super) fn new(
        path: Option<PathBuf>,
        current: Settings,
        load_error: Option<String>,
    ) -> Self {
        Self {
            path,
            last_saved: current.clone(),
            current,
            dirty_at: None,
            load_error,
            save_warned: false,
        }
    }
}

impl QuicklimeApp {
    pub(super) fn sync_settings_from_runtime(&mut self) {
        self.settings.current.zoom_mode = self.camera.base_zoom_mode;
        self.settings.current.smooth_scaling = self.camera.smooth_scaling;
        self.settings.current.files_sidebar_open = self.ui_state.files_sidebar_open;
        self.settings.current.files_sidebar_width =
            (self.ui_state.files_sidebar_width * 10.0).round() / 10.0;
        self.settings.current.info_panel_open = self.ui_state.info_panel_open;
        self.settings.current.info_panel_width =
            (self.ui_state.info_panel_width * 10.0).round() / 10.0;
        self.settings.current.match_explorer_sort = self.ui_state.match_explorer_sort;
        self.settings.current.video_volume =
            (self.media.video_volume.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        self.settings.current.video_muted = self.media.video_muted;
        self.settings.current.video_loop = self.media.video_loop;

        if let Some(window) = &self.window
            && !self.ui_state.fullscreen
            && window.is_minimized() != Some(true)
        {
            let maximized = window.is_maximized();
            self.settings.current.window_maximized = maximized;
            if !maximized {
                let size = window.inner_size();
                if size.width > 0
                    && size.height > 0
                    && let Ok(pos) = window.outer_position()
                    && pos.x > -30_000
                    && pos.y > -30_000
                {
                    self.settings.current.window_rect = Some(WindowRect {
                        x: pos.x,
                        y: pos.y,
                        width: size.width,
                        height: size.height,
                    });
                }
            }
        }

        if self.settings.current != self.settings.last_saved && self.settings.dirty_at.is_none() {
            self.settings.dirty_at = Some(Instant::now() + Duration::from_millis(500));
        }
    }

    pub(super) fn flush_settings_if_dirty(&mut self) {
        self.settings.dirty_at = None;
        if self.settings.load_error.is_some() {
            // Preserve the user's unreadable/corrupt settings file rather than overwriting it with defaults.
            return;
        }
        if self.settings.current == self.settings.last_saved {
            return;
        }
        let Some(path) = &self.settings.path else {
            return;
        };
        if let Err(err) = settings::save_to_path(&self.settings.current, path) {
            eprintln!("warning: {err}");
            if !self.settings.save_warned {
                self.settings.save_warned = true;
                self.ui_state.show_toast(
                    format!("Could not save settings: {err}"),
                    Duration::from_secs(4),
                );
            }
        } else {
            self.settings.last_saved = self.settings.current.clone();
            self.settings.save_warned = false;
        }
    }
}
