use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::codec::stream::AnimationStreamPlayer;
use crate::codec::{DecodedFrame, DecodedImage, ImageMetadata, LoopCount};

use super::edit::JpegLosslessPlan;
use super::{AppEvent, QuicklimeApp};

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

#[derive(Default)]
pub(super) struct MediaState {
    pub(super) active_image: Option<Arc<DecodedImage>>,
    pub(super) active_displayed_frame: Option<Arc<DecodedFrame>>,
    pub(super) anim_stream: Option<AnimationStreamPlayer>,
    pub(super) anim_waiting_frame: Option<usize>,
    pub(super) anim: AnimPlayback,
}

impl QuicklimeApp {
    pub(super) fn clear_active_media(&mut self) {
        self.cancel_and_clear_svg_zoom();
        self.media.active_image = None;
        self.media.active_displayed_frame = None;
        self.edit.session = None;
        self.edit.jpeg_lossless = None;
        self.clear_anim_edit_state();
        self.media.anim_stream = None;
        self.media.anim_waiting_frame = None;
        self.media.anim = AnimPlayback::default();
        self.ui_state.crop = None;
        self.ui_state.censor = None;
        self.ui_state.color_adjust = None;
        self.close_save_panel(true);
        self.clear_filter_panel();
        self.ui_state.resize_modal = None;
        self.ui_state.wallpaper_modal = None;
        self.ui_state.image_metadata = ImageMetadata::default();
        self.ui_state.expanded_metadata_keys.clear();
        self.sync_edit_ui_state();
        self.sync_anim_seeking_ui();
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
        self.cancel_and_clear_svg_zoom();
        self.media.anim_stream = None;
        self.media.anim_waiting_frame = None;
        self.edit.session = None;
        self.edit.jpeg_lossless = (img.format_name == "JPEG").then(JpegLosslessPlan::new);
        self.clear_anim_edit_state();
        self.edit.anim_source_bytes = img.stream.as_ref().map(|s| Arc::clone(&s.bytes));
        self.ui_state.crop = None;
        self.ui_state.censor = None;
        self.ui_state.color_adjust = None;
        self.close_save_panel(true);
        self.clear_filter_panel();
        self.ui_state.resize_modal = None;
        self.ui_state.wallpaper_modal = None;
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
        let now = Instant::now();
        self.media.anim =
            AnimPlayback::reset_for_image(total_frames, frame.delay, img.is_multi_page, now);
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
        self.media.anim.step(delta, total);
        self.ui_state.anim_playing = false;
        self.ui_state.anim_frame_index = self.media.anim.frame_index;
        self.ui_state.anim_frame_count = total;
        if let Some(stream) = &self.media.anim_stream {
            stream.set_cursor(self.media.anim.frame_index, false);
        }
        self.upload_current_anim_frame(&img);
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
        if !self.media.anim.playing {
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
        }
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::AnimPlayback;
    use crate::codec::{DecodedFrame, LoopCount};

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
