use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::platform;
use crate::settings::{self, Settings, VIDEO_AUTO_PLAY_MAX_MB_CAP, WindowRect};
use crate::ui::SettingsModalState;

use super::{AppEvent, QuicklimeApp};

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

    pub(super) fn sync_single_instance_listener(&mut self) {
        if self.settings.current.single_instance {
            if self.single_instance_server.is_none() {
                let proxy = self.proxy.clone();
                self.single_instance_server =
                    platform::start_single_instance_listener(move |req| {
                        let _ = proxy.send_event(AppEvent::ExternalOpenRequest(req));
                    });
            }
        } else {
            self.single_instance_server = None;
        }
    }

    pub(super) fn open_settings_modal(&mut self) {
        self.sync_settings_from_runtime();
        let is_portable = self
            .settings
            .path
            .as_deref()
            .is_some_and(settings::is_portable_settings_path);
        self.ui_state.context_menu_pos = None;
        self.ui_state.settings_modal = Some(SettingsModalState::new(
            self.settings.current.clone(),
            self.settings.path.clone(),
            is_portable,
            self.settings.load_error.clone(),
        ));
        self.request_redraw();
    }

    pub(super) fn close_settings_modal(&mut self) {
        self.ui_state.settings_modal = None;
        self.flush_settings_if_dirty();
        self.request_redraw();
    }

    pub(super) fn apply_settings_from_modal(&mut self, next: Settings) {
        let prev_single = self.settings.current.single_instance;
        self.settings.current.single_instance = next.single_instance;
        if next.single_instance != prev_single {
            self.sync_single_instance_listener();
        }

        if next.zoom_mode != self.camera.base_zoom_mode {
            self.set_zoom_mode(next.zoom_mode);
        }

        if next.smooth_scaling != self.camera.smooth_scaling {
            self.camera.smooth_scaling = next.smooth_scaling;
            self.ui_state.smooth_scaling = next.smooth_scaling;
            self.sync_camera_transform();
        }

        self.ui_state.match_explorer_sort = next.match_explorer_sort;
        if next.sort_order != self.settings.current.sort_order {
            if self.ui_state.can_resort {
                self.apply_user_sort_order(next.sort_order);
            } else {
                self.settings.current.sort_order = next.sort_order;
                self.ui_state.sort_order = next.sort_order;
            }
        }

        let clamped_vol = (next.video_volume.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        if (clamped_vol - self.media.video_volume).abs() > 0.004
            || next.video_muted != self.media.video_muted
            || next.video_loop != self.media.video_loop
        {
            self.media.video_volume = clamped_vol;
            self.media.video_muted = next.video_muted;
            self.media.video_loop = next.video_loop;
            if let Some(player) = &self.media.video_player {
                player.set_volume(clamped_vol);
                player.set_muted(next.video_muted);
                player.set_looping(next.video_loop);
            }
            if let Some(video_ui) = &mut self.ui_state.video {
                video_ui.volume = clamped_vol;
                video_ui.muted = next.video_muted;
                video_ui.looping = next.video_loop;
            }
        }

        let clamped_max_mb = next.video_auto_play_max_mb.min(VIDEO_AUTO_PLAY_MAX_MB_CAP);
        self.settings.current.video_auto_play_max_mb = clamped_max_mb;
        if let Some(gate) = &mut self.ui_state.video_gate {
            if super::playback::exceeds_autoplay_limit(gate.byte_size, clamped_max_mb) {
                gate.threshold_mb = clamped_max_mb;
            } else {
                self.play_gated_video();
            }
        }

        self.settings.current.keybindings = next.keybindings.clone();
        self.ui_state.keybindings = next.keybindings;

        self.sync_settings_from_runtime();
        self.request_redraw();
    }

    pub(super) fn reveal_settings_file(&mut self) {
        let Some(path) = self.settings.path.clone() else {
            return;
        };
        if !path.exists()
            && self.settings.load_error.is_none()
            && let Err(err) = settings::save_to_path(&self.settings.current, &path)
        {
            self.ui_state.show_toast(
                format!("Could not create settings file: {err}"),
                Duration::from_secs(4),
            );
            self.request_redraw();
            return;
        }
        if let Err(err) = platform::reveal_in_explorer(&path) {
            self.ui_state.show_toast(err, Duration::from_secs(3));
        }
        self.request_redraw();
    }
}
