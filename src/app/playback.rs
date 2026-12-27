use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::cache::{CacheKey, cache_key_for};
use crate::codec::stream::AnimationStreamPlayer;
use crate::codec::{DecodedFrame, DecodedImage, ImageMetadata, LoopCount};
use crate::platform;
use crate::source::{ImageSource, normalized_path_id, video_format_label};
use crate::ui::{VideoGateState, VideoUiState};
use crate::video::{VideoErrorKind, VideoInput, VideoLoadState, VideoOpenOptions, VideoPlayer};

use super::edit::JpegLosslessPlan;
use super::{AppEvent, QuicklimeApp, archive_password_key};

pub(super) fn exceeds_autoplay_limit(byte_size: u64, limit_mb: u64) -> bool {
    limit_mb != 0 && byte_size > limit_mb.saturating_mul(1024 * 1024)
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct AnimPlayback {
    pub(super) frame_index: usize,
    pub(super) playing: bool,
    loops_done: u32,
    pub(super) completed: bool,
    next_frame_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AnimTick {
    pub(super) frame_changed: bool,
    pub(super) playback_changed: bool,
    pub(super) next_deadline: Option<Instant>,
}

impl AnimPlayback {
    pub(super) fn reset_for_image(
        frame_count: usize,
        first_delay: Duration,
        is_multi_page: bool,
        now: Instant,
    ) -> Self {
        if frame_count > 1 && !is_multi_page {
            Self {
                frame_index: 0,
                playing: true,
                loops_done: 0,
                completed: false,
                next_frame_at: Some(now + first_delay),
            }
        } else {
            Self::default()
        }
    }

    pub(super) fn reset_for_image_deferred(frame_count: usize, is_multi_page: bool) -> Self {
        if frame_count > 1 && !is_multi_page {
            Self {
                frame_index: 0,
                playing: true,
                loops_done: 0,
                completed: false,
                next_frame_at: None,
            }
        } else {
            Self::default()
        }
    }

    pub(super) fn start_clock(&mut self, now: Instant, delay: Duration) -> Option<Instant> {
        if self.playing {
            let deadline = now + delay;
            self.next_frame_at = Some(deadline);
            Some(deadline)
        } else {
            None
        }
    }

    pub(super) fn tick(
        &mut self,
        now: Instant,
        frames: &[Arc<DecodedFrame>],
        loop_count: LoopCount,
    ) -> AnimTick {
        if !self.playing || frames.len() <= 1 {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        }

        let Some(deadline) = self.next_frame_at else {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        };

        if now < deadline {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: Some(deadline),
            };
        }

        let next_idx = self.frame_index + 1;
        if next_idx >= frames.len() {
            self.loops_done += 1;
            if let LoopCount::Finite(max_loops) = loop_count
                && self.loops_done >= max_loops
            {
                self.playing = false;
                self.completed = true;
                self.next_frame_at = None;
                return AnimTick {
                    frame_changed: false,
                    playback_changed: true,
                    next_deadline: None,
                };
            }
            self.frame_index = 0;
        } else {
            self.frame_index = next_idx;
        }

        let next_deadline = now + frames[self.frame_index].delay;
        self.next_frame_at = Some(next_deadline);
        AnimTick {
            frame_changed: true,
            playback_changed: false,
            next_deadline: Some(next_deadline),
        }
    }

    /// Toggles playback, restarting from frame 0 if a finite animation already completed.
    /// Returns true if `frame_index` jumped back to 0.
    #[allow(dead_code)]
    pub(super) fn toggle_play(&mut self, now: Instant, frames: &[Arc<DecodedFrame>]) -> bool {
        let delay = frames
            .get(self.frame_index)
            .map(|f| f.delay)
            .unwrap_or(Duration::from_millis(100));
        self.toggle_play_with_delay(now, frames.len(), delay)
    }

    pub(super) fn toggle_play_with_delay(
        &mut self,
        now: Instant,
        frame_count: usize,
        current_delay: Duration,
    ) -> bool {
        if frame_count <= 1 {
            return false;
        }
        if self.playing {
            self.playing = false;
            self.next_frame_at = None;
            return false;
        }

        let restarted = if self.completed {
            self.frame_index = 0;
            self.loops_done = 0;
            self.completed = false;
            true
        } else {
            false
        };

        self.playing = true;
        self.next_frame_at = Some(now + current_delay);
        restarted
    }

    pub(super) fn next_stream_target(
        &self,
        total_frames: usize,
        loop_count: LoopCount,
    ) -> Option<usize> {
        let next_idx = self.frame_index + 1;
        if next_idx >= total_frames {
            if let LoopCount::Finite(max_loops) = loop_count
                && self.loops_done + 1 >= max_loops
            {
                return None;
            }
            Some(0)
        } else {
            Some(next_idx)
        }
    }

    pub(super) fn pause(&mut self) {
        self.playing = false;
        self.next_frame_at = None;
    }

    pub(super) fn step(&mut self, delta: isize, frame_count: usize) {
        if frame_count <= 1 {
            return;
        }
        self.playing = false;
        self.completed = false;
        self.next_frame_at = None;
        self.frame_index =
            (self.frame_index as isize + delta).rem_euclid(frame_count as isize) as usize;
    }
}

pub(super) struct MediaState {
    pub(super) active_image: Option<Arc<DecodedImage>>,
    pub(super) active_displayed_frame: Option<Arc<DecodedFrame>>,
    pub(super) anim_stream: Option<AnimationStreamPlayer>,
    pub(super) anim_waiting_frame: Option<usize>,
    pub(super) anim: AnimPlayback,
    pub(super) video_player: Option<VideoPlayer>,
    pub(super) active_video_path: Option<PathBuf>,
    pub(super) retiring_videos: Vec<(Option<PathBuf>, VideoPlayer)>,
    pub(super) active_video_key: Option<CacheKey>,
    pub(super) video_session_id: u64,
    pub(super) video_volume: f32,
    pub(super) video_muted: bool,
    pub(super) video_loop: bool,
}

impl MediaState {
    pub(super) fn new(video_volume: f32, video_muted: bool, video_loop: bool) -> Self {
        Self {
            active_image: None,
            active_displayed_frame: None,
            anim_stream: None,
            anim_waiting_frame: None,
            anim: AnimPlayback::default(),
            video_player: None,
            active_video_path: None,
            retiring_videos: Vec::new(),
            active_video_key: None,
            video_session_id: 0,
            video_volume: video_volume.clamp(0.0, 1.0),
            video_muted,
            video_loop,
        }
    }
}

impl QuicklimeApp {
    fn retire_active_video(&mut self) {
        self.media
            .retiring_videos
            .retain(|(_, player)| !player.is_finished());
        let path = self.media.active_video_path.take();
        if let Some(player) = self.media.video_player.take() {
            player.begin_shutdown();
            self.media.retiring_videos.push((path, player));
        }
        self.media.active_video_key = None;
        self.media.video_session_id = self.media.video_session_id.wrapping_add(1);
    }

    pub(super) fn clear_active_media(&mut self) {
        self.source.backing_revision = None;
        self.cancel_and_clear_svg_zoom();
        self.media.active_image = None;
        self.media.active_displayed_frame = None;
        self.retire_active_video();
        self.ui_state.video = None;
        self.ui_state.video_gate = None;
        self.edit.session = None;
        self.edit.jpeg_lossless = None;
        self.clear_anim_edit_state();
        self.media.anim_stream = None;
        self.media.anim_waiting_frame = None;
        self.media.anim = AnimPlayback::default();
        self.ui_state.crop = None;
        self.ui_state.censor = None;
        self.clear_adjust_panel();
        self.close_qr_reader();
        self.close_save_panel(true);
        self.ui_state.resize_modal = None;
        self.ui_state.wallpaper_modal = None;
        self.close_print_modal();
        self.ui_state.image_metadata = ImageMetadata::default();
        self.ui_state.expanded_metadata_keys.clear();
        self.sync_edit_ui_state();
        self.sync_anim_seeking_ui();
        self.sync_startup_overlay_preview();
    }

    pub(super) fn take_video_players_for_path(&mut self, target_path: &Path) -> Vec<VideoPlayer> {
        let target_id = normalized_path_id(target_path);
        self.media
            .retiring_videos
            .retain(|(_, player)| !player.is_finished());

        let mut players = Vec::new();
        if self
            .media
            .active_video_path
            .as_deref()
            .is_some_and(|p| normalized_path_id(p) == target_id)
            && let Some(player) = self.media.video_player.take()
        {
            player.begin_shutdown();
            players.push(player);
            self.media.active_video_path = None;
            self.media.active_video_key = None;
            self.media.video_session_id = self.media.video_session_id.wrapping_add(1);
        }

        let mut i = 0;
        while i < self.media.retiring_videos.len() {
            let matches = self.media.retiring_videos[i]
                .0
                .as_deref()
                .is_some_and(|p| normalized_path_id(p) == target_id);
            if matches {
                let (_, player) = self.media.retiring_videos.swap_remove(i);
                player.begin_shutdown();
                players.push(player);
            } else {
                i += 1;
            }
        }
        players
    }

    pub(super) fn begin_shutdown_all_videos(&mut self) {
        if let Some(player) = self.media.video_player.take() {
            player.begin_shutdown();
        }
        self.media.active_video_path = None;
        self.media.active_video_key = None;
        self.media.video_session_id = self.media.video_session_id.wrapping_add(1);
        for (_, player) in self.media.retiring_videos.drain(..) {
            player.begin_shutdown();
        }
    }

    pub(super) fn open_video_entry(&mut self, source: &Arc<dyn ImageSource>, index: usize) {
        self.close_qr_reader();
        let meta = source.entry_meta(index);
        let max_mb = self.settings.current.video_auto_play_max_mb;
        if let Some(byte_size) = meta.as_ref().and_then(|m| m.byte_size)
            && exceeds_autoplay_limit(byte_size, max_mb)
        {
            self.retire_active_video();
            self.media.active_video_key =
                cache_key_for(source.as_ref(), self.source.source_id, index);
            let ext = meta.as_ref().and_then(|m| m.extension.as_deref());
            let display_name = meta
                .as_ref()
                .map(|m| m.display_name.clone())
                .unwrap_or_else(|| "Video".to_owned());
            let format_name = video_format_label(ext);
            self.ui_state.format_name = Some(format_name);
            self.ui_state.loading = false;
            self.ui_state.error_title = None;
            self.ui_state.error_message = None;
            self.ui_state.video = None;
            self.ui_state.video_gate = Some(VideoGateState {
                display_name,
                byte_size,
                format_name,
                threshold_mb: max_mb,
                can_open_external: source.entry_path(index).is_some(),
            });
            self.refresh_fs_metadata();
            self.sync_edit_ui_state();
            self.sync_camera_transform();
            return;
        }
        self.open_video_entry_force(source, index);
    }

    pub(super) fn open_video_entry_force(&mut self, source: &Arc<dyn ImageSource>, index: usize) {
        self.close_qr_reader();
        self.ui_state.video_gate = None;
        self.retire_active_video();
        let session_id = self.media.video_session_id;

        let ext = source.entry_meta(index).and_then(|m| m.extension);
        let file_path = source.entry_path(index);
        self.media.active_video_path = file_path.clone();
        let input = if let Some(path) = file_path {
            VideoInput::FilePath(path)
        } else {
            VideoInput::ArchiveEntry {
                source: Arc::clone(source),
                index,
                extension: ext.clone().unwrap_or_default(),
            }
        };

        self.media.active_video_key = cache_key_for(source.as_ref(), self.source.source_id, index);
        self.ui_state.format_name = Some(video_format_label(ext.as_deref()));
        self.ui_state.loading = true;
        self.ui_state.error_title = None;
        self.ui_state.error_message = None;
        self.ui_state.video = Some(VideoUiState::loading(
            self.media.video_loop,
            self.media.video_muted,
            self.media.video_volume,
        ));
        self.refresh_fs_metadata();

        let proxy = self.proxy.clone();
        let on_update = Arc::new(move || {
            let _ = proxy.send_event(AppEvent::VideoUpdated(session_id));
        });
        let options = VideoOpenOptions {
            autoplay: true,
            looping: self.media.video_loop,
            muted: self.media.video_muted,
            volume: self.media.video_volume,
        };
        self.media.video_player = Some(VideoPlayer::open(input, options, on_update));
        self.sync_edit_ui_state();
        self.sync_camera_transform();
    }

    pub(super) fn play_gated_video(&mut self) {
        if self.ui_state.video_gate.is_none() {
            return;
        }
        let Some(source) = self.source.source.clone() else {
            return;
        };
        let idx = self.source.active_index;
        if idx >= source.len() {
            return;
        }
        self.open_video_entry_force(&source, idx);
        self.request_redraw();
    }

    pub(super) fn open_active_in_default_app(&mut self) {
        let Some(path) = self.ui_state.active_path.as_deref() else {
            self.ui_state
                .show_toast("No file on disk to open externally", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        if let Err(err) = platform::open_with_default_app(path) {
            self.ui_state.show_toast(err, Duration::from_secs(3));
            self.request_redraw();
        }
    }

    pub(super) fn handle_video_updated(&mut self, session_id: u64) {
        if session_id != self.media.video_session_id {
            return;
        }
        let Some(player) = &self.media.video_player else {
            return;
        };
        let snap = player.snapshot();
        let latest_frame = player.take_latest_frame();

        if let Some(frame) = latest_frame {
            let mut downscaled_notice = None;
            if let Some(gpu) = &mut self.gpu {
                match gpu.frame_renderer.viewport_mut().update_video_frame(
                    &gpu.device,
                    &gpu.queue,
                    frame.width,
                    frame.height,
                    &frame.rgba,
                ) {
                    Ok(scaled) => downscaled_notice = scaled,
                    Err(err) => {
                        self.ui_state.loading = false;
                        self.ui_state.error_title =
                            Some("Unable to display video frame".to_owned());
                        self.ui_state.error_message = Some(err);
                        self.request_redraw();
                        return;
                    }
                }
            }
            self.ui_state.image_dimensions = Some((frame.width, frame.height));
            self.media.active_displayed_frame = Some(frame);
            if self.gpu.is_none() {
                self.sync_startup_overlay_preview();
            }
            self.sync_camera_transform();
            if let Some((tw, th)) = downscaled_notice
                && self.ui_state.loading
            {
                self.ui_state.show_toast(
                    format!("Scaled to {tw}×{th} to fit GPU texture limit"),
                    Duration::from_secs(3),
                );
            }
        }

        if let Some(video_ui) = &mut self.ui_state.video {
            video_ui.playing = snap.playing;
            video_ui.ended = snap.ended;
            video_ui.looping = snap.looping;
            video_ui.muted = snap.muted;
            video_ui.volume = snap.volume;
            video_ui.current_time = snap.current_time;
            video_ui.duration = snap.duration;
            video_ui.has_audio = snap.has_audio;
        }

        match snap.state {
            VideoLoadState::Loading => {
                if self.media.active_displayed_frame.is_some() {
                    self.ui_state.loading = false;
                }
            }
            VideoLoadState::Ready => {
                self.ui_state.loading = false;
                self.ui_state.error_title = None;
                self.ui_state.error_message = None;
            }
            VideoLoadState::Error => {
                self.ui_state.loading = false;
                self.media.active_displayed_frame = None;
                self.ui_state.image_dimensions = None;
                if let Some(gpu) = &mut self.gpu {
                    gpu.frame_renderer.viewport_mut().clear_image();
                } else {
                    self.sync_startup_overlay_preview();
                }
                match snap.error_kind {
                    Some(VideoErrorKind::PasswordRequired) => {
                        if let Some(archive_path) = self.source.active_archive_path.clone() {
                            self.open_password_prompt(
                                archive_path,
                                None,
                                Some(self.source.active_index),
                            );
                        } else {
                            self.ui_state.error_title = Some("Password required".to_owned());
                            self.ui_state.error_message = snap.error;
                        }
                    }
                    Some(VideoErrorKind::WrongPassword) => {
                        if let Some(archive_path) = self.source.active_archive_path.clone() {
                            self.source
                                .archive_passwords
                                .remove(&archive_password_key(&archive_path));
                            self.open_password_prompt(
                                archive_path,
                                Some("Incorrect password. Please try again.".to_owned()),
                                Some(self.source.active_index),
                            );
                        } else {
                            self.ui_state.error_title = Some("Incorrect password".to_owned());
                            self.ui_state.error_message = snap.error;
                        }
                    }
                    Some(VideoErrorKind::Other) | None => {
                        self.ui_state.error_title = Some("Unable to play video".to_owned());
                        self.ui_state.error_message = Some(
                            snap.error
                                .unwrap_or_else(|| "Unknown video error".to_owned()),
                        );
                    }
                }
            }
        }

        self.request_redraw();
    }

    pub(super) fn toggle_video_play(&mut self) {
        let Some(player) = &self.media.video_player else {
            return;
        };
        if player.snapshot().state == VideoLoadState::Error {
            return;
        }
        player.toggle_play();
        if let Some(video_ui) = &mut self.ui_state.video {
            if video_ui.ended && !video_ui.looping {
                video_ui.ended = false;
                video_ui.current_time = 0.0;
                video_ui.playing = true;
            } else {
                video_ui.playing = !video_ui.playing;
            }
        }
        self.request_redraw();
    }

    pub(super) fn seek_video(&mut self, seconds: f64) {
        let Some(player) = &self.media.video_player else {
            return;
        };
        if player.snapshot().state == VideoLoadState::Error {
            return;
        }
        player.seek(seconds);
        if let Some(video_ui) = &mut self.ui_state.video {
            let dur = video_ui.duration;
            video_ui.current_time = if dur.is_finite() && dur > 0.0 {
                seconds.clamp(0.0, dur)
            } else {
                seconds.max(0.0)
            };
        }
        self.request_redraw();
    }

    pub(super) fn seek_video_relative(&mut self, delta_secs: f64) {
        let Some(player) = &self.media.video_player else {
            return;
        };
        if player.snapshot().state == VideoLoadState::Error {
            return;
        }
        player.seek_relative(delta_secs);
        self.request_redraw();
    }

    pub(super) fn step_video_frame(&mut self, forward: bool) {
        let Some(player) = &self.media.video_player else {
            return;
        };
        if player.snapshot().state == VideoLoadState::Error {
            return;
        }
        player.step_frame(forward);
        if let Some(video_ui) = &mut self.ui_state.video {
            video_ui.playing = false;
        }
        self.request_redraw();
    }

    pub(super) fn toggle_video_mute(&mut self) {
        let currently_muted = self.media.video_muted || self.media.video_volume <= 0.001;
        if currently_muted {
            self.media.video_muted = false;
            if self.media.video_volume <= 0.001 {
                self.media.video_volume = 0.5;
                if let Some(player) = &self.media.video_player {
                    player.set_volume(self.media.video_volume);
                }
                if let Some(video_ui) = &mut self.ui_state.video {
                    video_ui.volume = self.media.video_volume;
                }
            }
        } else {
            self.media.video_muted = true;
        }
        if let Some(player) = &self.media.video_player {
            player.set_muted(self.media.video_muted);
        }
        if let Some(video_ui) = &mut self.ui_state.video {
            video_ui.muted = self.media.video_muted;
        }
        self.sync_settings_from_runtime();
        if self.ui_state.fullscreen {
            self.ui_state.show_toast(
                if self.media.video_muted {
                    "Audio muted"
                } else {
                    "Audio unmuted"
                },
                Duration::from_secs(2),
            );
        }
        self.request_redraw();
    }

    pub(super) fn set_video_volume(&mut self, volume: f32) {
        let clamped = volume.clamp(0.0, 1.0);
        self.media.video_volume = clamped;
        if self.media.video_muted && clamped > 0.0 {
            self.media.video_muted = false;
            if let Some(player) = &self.media.video_player {
                player.set_muted(false);
            }
        }
        if let Some(player) = &self.media.video_player {
            player.set_volume(clamped);
        }
        if let Some(video_ui) = &mut self.ui_state.video {
            video_ui.volume = clamped;
            video_ui.muted = self.media.video_muted;
        }
        self.sync_settings_from_runtime();
        self.request_redraw();
    }

    pub(super) fn toggle_video_loop(&mut self) {
        self.media.video_loop = !self.media.video_loop;
        if let Some(player) = &self.media.video_player {
            player.set_looping(self.media.video_loop);
        }
        if let Some(video_ui) = &mut self.ui_state.video {
            video_ui.looping = self.media.video_loop;
        }
        self.sync_settings_from_runtime();
        self.request_redraw();
    }

    pub(super) fn sync_anim_seeking_ui(&mut self) {
        self.ui_state.anim_seeking = self.media.anim_waiting_frame.is_some();
        self.ui_state.anim_seek_progress = if self.ui_state.anim_seeking {
            self.media
                .anim_stream
                .as_ref()
                .and_then(AnimationStreamPlayer::seek_progress)
        } else {
            None
        };
    }

    pub(super) fn activate_decoded_image(&mut self, img: Arc<DecodedImage>) {
        self.source.backing_revision = self
            .startup
            .fast_opened_image
            .as_ref()
            .filter(|(_, _, fast)| Arc::ptr_eq(fast, &img))
            .map(|(_, revision, _)| *revision)
            .or_else(|| {
                self.source
                    .active_folder
                    .as_ref()
                    .map(|folder| folder.entry_revision(self.source.active_index))
            });
        self.cancel_and_clear_svg_zoom();
        self.media.anim_stream = None;
        self.media.anim_waiting_frame = None;
        self.edit.session = None;
        self.edit.jpeg_lossless = (img.format_name == "JPEG").then(JpegLosslessPlan::new);
        self.clear_anim_edit_state();
        self.edit.anim_source_bytes = img.stream.as_ref().map(|s| Arc::clone(&s.bytes));
        self.ui_state.crop = None;
        self.ui_state.censor = None;
        self.clear_adjust_panel();
        self.close_qr_reader();
        self.close_save_panel(true);
        self.ui_state.resize_modal = None;
        self.ui_state.wallpaper_modal = None;
        self.close_print_modal();
        self.sync_anim_seeking_ui();

        let Some(frame) = img.frames.first().cloned() else {
            return;
        };
        let mut downscaled_notice = None;
        if let Some(gpu) = &mut self.gpu {
            match gpu.frame_renderer.viewport_mut().set_image_frame(
                &gpu.device,
                &gpu.queue,
                Arc::clone(&frame),
                img.overview.clone(),
            ) {
                Ok(scaled) => downscaled_notice = scaled,
                Err(err) => {
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("Unable to display image".to_owned());
                    self.ui_state.error_message = Some(err);
                    return;
                }
            }
        }

        let total_frames = img.frame_count();
        self.media.anim = if self.startup.first_gpu_frame_presented {
            AnimPlayback::reset_for_image(
                total_frames,
                frame.delay,
                img.is_multi_page,
                Instant::now(),
            )
        } else {
            AnimPlayback::reset_for_image_deferred(total_frames, img.is_multi_page)
        };
        self.media.active_displayed_frame = Some(Arc::clone(&frame));

        if let Some(spec) = img.stream.clone() {
            let proxy = self.proxy.clone();
            let on_ready = Arc::new(move || {
                let _ = proxy.send_event(AppEvent::AnimFrameReady);
            });
            let stream = AnimationStreamPlayer::new(spec, frame, on_ready);
            self.ui_state.anim_frame_count = stream.total_frames();
            self.media.anim_stream = Some(stream);
        } else {
            self.ui_state.anim_frame_count = img.frames.len();
        }

        self.ui_state.loading = false;
        self.ui_state.error_title = None;
        self.ui_state.error_message = None;
        self.ui_state.image_dimensions = Some((
            self.media
                .active_displayed_frame
                .as_ref()
                .map_or(0, |f| f.width),
            self.media
                .active_displayed_frame
                .as_ref()
                .map_or(0, |f| f.height),
        ));
        self.ui_state.format_name = Some(img.format_name);
        self.ui_state.anim_frame_index = 0;
        self.ui_state.anim_playing = self.media.anim.playing;
        self.ui_state.anim_is_multi_page = img.is_multi_page;
        self.ui_state.image_metadata = img.metadata.clone();
        self.ui_state.expanded_metadata_keys.clear();
        self.refresh_fs_metadata();

        if let Some((tw, th)) = downscaled_notice {
            self.ui_state.show_toast(
                format!("Scaled to {tw}×{th} to fit GPU texture limit"),
                Duration::from_secs(3),
            );
        } else if img.truncated_frames {
            self.ui_state.show_toast(
                format!(
                    "Animation stopped early at {} frames due to a corrupt stream",
                    img.frames.len()
                ),
                Duration::from_secs(3),
            );
        }

        self.media.active_image = Some(img);
        self.sync_edit_ui_state();
        self.sync_camera_transform();
        if self.gpu.is_none() {
            self.sync_startup_overlay_preview();
        }
    }

    pub(super) fn sync_active_media_to_gpu(&mut self) {
        let Some(frame) = self.media.active_displayed_frame.clone() else {
            return;
        };
        let is_video = self.media.video_player.is_some();
        let overview = if is_video {
            None
        } else {
            reusable_overview_for_frame(
                self.media.active_image.as_deref(),
                &frame,
                self.edit.has_unsaved_edits(),
            )
        };
        let Some(gpu) = &mut self.gpu else {
            return;
        };
        let upload_res = if is_video {
            gpu.frame_renderer.viewport_mut().update_video_frame(
                &gpu.device,
                &gpu.queue,
                frame.width,
                frame.height,
                &frame.rgba,
            )
        } else {
            gpu.frame_renderer.viewport_mut().set_image_frame(
                &gpu.device,
                &gpu.queue,
                frame,
                overview,
            )
        };
        match upload_res {
            Ok(Some((tw, th))) => {
                self.ui_state.show_toast(
                    format!("Scaled to {tw}×{th} to fit GPU texture limit"),
                    Duration::from_secs(3),
                );
            }
            Ok(None) => {}
            Err(err) => {
                self.ui_state.loading = false;
                self.ui_state.error_title = Some("Unable to display image".to_owned());
                self.ui_state.error_message = Some(err);
            }
        }
        self.sync_camera_transform();
    }

    pub(super) fn toggle_anim_play(&mut self) {
        let Some(img) = self.media.active_image.clone() else {
            return;
        };
        if img.is_multi_page {
            return;
        }
        let frame_count = self
            .media
            .anim_stream
            .as_ref()
            .map(AnimationStreamPlayer::total_frames)
            .unwrap_or(img.frames.len());
        let current_delay = self
            .media
            .active_displayed_frame
            .as_ref()
            .map(|f| f.delay)
            .unwrap_or(Duration::from_millis(100));
        let restarted =
            self.media
                .anim
                .toggle_play_with_delay(Instant::now(), frame_count, current_delay);
        self.ui_state.anim_playing = self.media.anim.playing;
        if self.media.anim.playing {
            self.close_qr_reader();
            self.media.anim_waiting_frame = None;
            if let Some(stream) = &self.media.anim_stream {
                stream.set_cursor(self.media.anim.frame_index, true);
            }
        } else {
            self.media.anim_waiting_frame = None;
            if let Some(stream) = &self.media.anim_stream {
                stream.set_cursor(self.media.anim.frame_index, false);
            }
        }
        self.sync_anim_seeking_ui();
        if restarted {
            self.upload_current_anim_frame(&img);
        }
        self.request_redraw();
    }

    pub(super) fn pause_animation_playback(&mut self) {
        self.media.anim.pause();
        self.ui_state.anim_playing = false;
        self.media.anim_waiting_frame = None;
        if let Some(stream) = &self.media.anim_stream {
            stream.set_cursor(self.media.anim.frame_index, false);
        }
        self.sync_anim_seeking_ui();
    }

    pub(super) fn step_anim_frame(&mut self, delta: isize) {
        let Some(img) = self.media.active_image.clone() else {
            return;
        };
        let total = self
            .media
            .anim_stream
            .as_ref()
            .map(AnimationStreamPlayer::total_frames)
            .unwrap_or(img.frames.len());
        if total <= 1 {
            return;
        }
        self.media.anim.step(delta, total);
        self.ui_state.anim_playing = false;
        self.ui_state.anim_frame_index = self.media.anim.frame_index;
        self.ui_state.anim_frame_count = total;
        if let Some(stream) = &self.media.anim_stream {
            stream.set_cursor(self.media.anim.frame_index, false);
        }
        self.upload_current_anim_frame(&img);
        if self.media.anim_waiting_frame.is_none() {
            self.rescan_qr_if_open();
        }
        self.request_redraw();
    }

    pub(super) fn upload_frame_to_gpu(&mut self, frame: Arc<DecodedFrame>, frame_index: usize) {
        let frame = match self.transform_anim_frame(frame, frame_index) {
            Ok(f) => f,
            Err(err) => {
                self.ui_state.show_toast(
                    format!("Animation frame error: {err}"),
                    Duration::from_secs(3),
                );
                return;
            }
        };
        self.upload_raw_frame_to_gpu(frame, frame_index);
    }

    pub(super) fn upload_raw_frame_to_gpu(&mut self, frame: Arc<DecodedFrame>, frame_index: usize) {
        let dims = (frame.width, frame.height);
        if let Some(gpu) = &mut self.gpu
            && let Err(err) = gpu.frame_renderer.viewport_mut().update_image_frame(
                &gpu.device,
                &gpu.queue,
                Arc::clone(&frame),
                None,
            )
        {
            self.ui_state.error_message = Some(err);
        }
        self.ui_state.image_dimensions = Some(dims);
        self.ui_state.anim_frame_index = frame_index;
        self.media.active_displayed_frame = Some(frame);
        if self.gpu.is_none() {
            self.sync_startup_overlay_preview();
        }
        self.sync_camera_transform();
    }

    pub(super) fn upload_current_anim_frame(&mut self, img: &DecodedImage) {
        let target_idx = self.media.anim.frame_index;
        if let Some(stream) = &self.media.anim_stream {
            if let Some(frame) = stream.get_frame(target_idx) {
                self.media.anim_waiting_frame = None;
                self.sync_anim_seeking_ui();
                self.upload_frame_to_gpu(frame, target_idx);
            } else {
                self.media.anim_waiting_frame = Some(target_idx);
                self.ui_state.anim_frame_index = target_idx;
                self.sync_anim_seeking_ui();
            }
            return;
        }
        let Some(frame) = img.frames.get(target_idx).cloned() else {
            return;
        };
        self.upload_frame_to_gpu(frame, target_idx);
    }

    pub(super) fn advance_animation_if_due(&mut self, now: Instant) -> AnimTick {
        if !self.media.anim.playing || self.gpu.is_none() || !self.startup.first_gpu_frame_presented
        {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        }
        let Some(img) = self.media.active_image.clone() else {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        };

        if let Some(stream) = &self.media.anim_stream {
            let total_frames = stream.total_frames();
            self.ui_state.anim_frame_count = total_frames;
            if total_frames <= 1 || self.media.anim_waiting_frame.is_some() {
                return AnimTick {
                    frame_changed: false,
                    playback_changed: false,
                    next_deadline: None,
                };
            }
            let Some(deadline) = self.media.anim.next_frame_at else {
                return AnimTick {
                    frame_changed: false,
                    playback_changed: false,
                    next_deadline: None,
                };
            };
            if now < deadline {
                return AnimTick {
                    frame_changed: false,
                    playback_changed: false,
                    next_deadline: Some(deadline),
                };
            }

            let Some(next_idx) = self
                .media
                .anim
                .next_stream_target(total_frames, img.loop_count)
            else {
                self.media.anim.playing = false;
                self.media.anim.completed = true;
                self.media.anim.next_frame_at = None;
                self.ui_state.anim_playing = false;
                stream.set_cursor(self.media.anim.frame_index, false);
                return AnimTick {
                    frame_changed: false,
                    playback_changed: true,
                    next_deadline: None,
                };
            };

            let wrapped = next_idx == 0;
            if let Some(frame) = stream.get_frame(next_idx) {
                if wrapped {
                    self.media.anim.loops_done += 1;
                }
                self.media.anim.frame_index = next_idx;
                let next_deadline = now + frame.delay;
                self.media.anim.next_frame_at = Some(next_deadline);
                stream.set_cursor(next_idx, true);
                self.upload_frame_to_gpu(frame, next_idx);
                return AnimTick {
                    frame_changed: true,
                    playback_changed: false,
                    next_deadline: Some(next_deadline),
                };
            }

            // Hold cleanly at current frame until the streamer decodes `next_idx`.
            self.media.anim_waiting_frame = Some(next_idx);
            self.media.anim.next_frame_at = None;
            stream.set_cursor(next_idx, true);
            self.sync_anim_seeking_ui();
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        }

        let tick = self.media.anim.tick(now, &img.frames, img.loop_count);
        if tick.frame_changed {
            self.upload_current_anim_frame(&img);
        }
        if tick.playback_changed {
            self.ui_state.anim_playing = self.media.anim.playing;
        }
        tick
    }

    pub(super) fn handle_anim_frame_ready(&mut self) {
        let Some(stream) = &self.media.anim_stream else {
            return;
        };
        let total = stream.total_frames();
        self.ui_state.anim_frame_count = total;
        if let Some(err) = stream.take_error() {
            self.media.anim.playing = false;
            self.media.anim.next_frame_at = None;
            self.media.anim_waiting_frame = None;
            self.sync_anim_seeking_ui();
            self.ui_state.anim_playing = false;
            self.ui_state.show_toast(
                format!("Animation stream stopped: {err}"),
                Duration::from_secs(4),
            );
            self.request_redraw();
            return;
        }

        let Some(target_idx) = self.media.anim_waiting_frame else {
            return;
        };
        let wrapped = target_idx == 0 && self.media.anim.frame_index > 0;
        let Some(frame) = stream.get_frame(target_idx) else {
            self.sync_anim_seeking_ui();
            self.request_redraw();
            return;
        };

        self.media.anim_waiting_frame = None;
        self.sync_anim_seeking_ui();
        if self.media.anim.playing && wrapped {
            self.media.anim.loops_done += 1;
        }
        self.media.anim.frame_index = target_idx;
        let delay = frame.delay;
        self.upload_frame_to_gpu(frame, target_idx);
        if self.media.anim.playing {
            self.media.anim.next_frame_at = Some(Instant::now() + delay);
        } else {
            self.rescan_qr_if_open();
        }
        self.request_redraw();
    }
}

fn reusable_overview_for_frame(
    active_image: Option<&DecodedImage>,
    displayed_frame: &Arc<DecodedFrame>,
    has_unsaved_edits: bool,
) -> Option<Arc<DecodedFrame>> {
    if has_unsaved_edits {
        return None;
    }
    let img = active_image?;
    let first = img.frames.first()?;
    if Arc::ptr_eq(first, displayed_frame) {
        img.overview.clone()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{AnimPlayback, exceeds_autoplay_limit, reusable_overview_for_frame};
    use crate::codec::{DecodedFrame, DecodedImage, ImageMetadata, LoopCount, OutputColorProfile};

    #[test]
    fn autoplay_allows_files_at_the_limit_and_unlimited_playback() {
        let size = 500 * 1024 * 1024;
        assert!(exceeds_autoplay_limit(size + 1, 500));
        assert!(!exceeds_autoplay_limit(size, 500));
        assert!(!exceeds_autoplay_limit(size, 0));
    }

    #[test]
    fn deferred_animation_waits_for_clock_start() {
        let t0 = Instant::now();
        let frames = [
            Arc::new(DecodedFrame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                delay: Duration::from_millis(50),
            }),
            Arc::new(DecodedFrame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                delay: Duration::from_millis(50),
            }),
        ];
        let mut anim = AnimPlayback::reset_for_image_deferred(frames.len(), false);
        assert!(anim.playing);

        let before_present = anim.tick(t0 + Duration::from_secs(5), &frames, LoopCount::Finite(1));
        assert!(!before_present.frame_changed);
        assert!(!before_present.playback_changed);
        assert_eq!(before_present.next_deadline, None);
        assert_eq!(anim.frame_index, 0);
        assert!(!anim.completed);

        let present_at = t0 + Duration::from_secs(5);
        assert_eq!(
            anim.start_clock(present_at, frames[0].delay),
            Some(present_at + frames[0].delay)
        );
        let too_soon = anim.tick(
            present_at + Duration::from_millis(25),
            &frames,
            LoopCount::Finite(1),
        );
        assert!(!too_soon.frame_changed);
        assert_eq!(anim.frame_index, 0);

        let after_delay = anim.tick(
            present_at + Duration::from_millis(50),
            &frames,
            LoopCount::Finite(1),
        );
        assert!(after_delay.frame_changed);
        assert_eq!(anim.frame_index, 1);
    }

    #[test]
    fn reusable_overview_requires_unedited_original_frame_zero() {
        let frame0 = Arc::new(DecodedFrame {
            width: 4,
            height: 4,
            rgba: vec![0; 64],
            delay: Duration::ZERO,
        });
        let edited = Arc::new(DecodedFrame {
            width: 4,
            height: 4,
            rgba: vec![255; 64],
            delay: Duration::ZERO,
        });
        let overview = Arc::new(DecodedFrame {
            width: 2,
            height: 2,
            rgba: vec![1; 16],
            delay: Duration::ZERO,
        });
        let img = DecodedImage {
            frames: vec![Arc::clone(&frame0)],
            overview: Some(Arc::clone(&overview)),
            stream: None,
            loop_count: LoopCount::Infinite,
            is_multi_page: false,
            truncated_frames: false,
            format_name: "PNG",
            metadata: ImageMetadata::default(),
            color_target: OutputColorProfile::srgb(),
            svg: None,
        };

        let reused = reusable_overview_for_frame(Some(&img), &frame0, false);
        assert!(reused.is_some_and(|ov| Arc::ptr_eq(&ov, &overview)));
        assert!(reusable_overview_for_frame(Some(&img), &frame0, true).is_none());
        assert!(reusable_overview_for_frame(Some(&img), &edited, false).is_none());
        assert!(reusable_overview_for_frame(Some(&img), &edited, true).is_none());
    }

    #[test]
    fn animation_tick_waits_between_frames_and_restarts_after_finite_completion() {
        let t0 = Instant::now();
        let frames = [
            Arc::new(DecodedFrame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                delay: Duration::from_millis(100),
            }),
            Arc::new(DecodedFrame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                delay: Duration::from_millis(100),
            }),
        ];
        let mut anim = AnimPlayback::reset_for_image(frames.len(), frames[0].delay, false, t0);

        // Before deadline: must not trigger a frame or playback redraw.
        let early = anim.tick(
            t0 + Duration::from_millis(40),
            &frames,
            LoopCount::Finite(1),
        );
        assert!(!early.frame_changed);
        assert!(!early.playback_changed);
        assert!(early.next_deadline.is_some());

        // Advance to frame 1.
        let f1 = anim.tick(
            t0 + Duration::from_millis(100),
            &frames,
            LoopCount::Finite(1),
        );
        assert!(f1.frame_changed);
        assert_eq!(anim.frame_index, 1);

        // Pause mid-animation and resume: keeps frame index 1.
        assert!(!anim.toggle_play(t0 + Duration::from_millis(120), &frames));
        assert!(!anim.playing);
        assert!(!anim.toggle_play(t0 + Duration::from_millis(130), &frames));
        assert!(anim.playing);
        assert_eq!(anim.frame_index, 1);

        // Complete finite loop: stops at frame 1 with completed = true.
        let done = anim.tick(
            t0 + Duration::from_millis(240),
            &frames,
            LoopCount::Finite(1),
        );
        assert!(!done.frame_changed);
        assert!(done.playback_changed);
        assert!(!anim.playing);
        assert!(anim.completed);

        // Pressing Play after finite completion restarts at frame 0.
        assert!(anim.toggle_play(t0 + Duration::from_millis(300), &frames));
        assert!(anim.playing);
        assert!(!anim.completed);
        assert_eq!(anim.frame_index, 0);
    }
}
