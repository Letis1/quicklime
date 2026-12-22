#[cfg(windows)]
mod windows_mf;

use std::path::PathBuf;
use std::sync::Arc;

use crate::codec::DecodedFrame;
use crate::source::ImageSource;

/// Input media source opened by `VideoPlayer`.
pub enum VideoInput {
    FilePath(PathBuf),
    ArchiveEntry {
        source: Arc<dyn ImageSource>,
        index: usize,
        extension: String,
    },
}

/// Initial playback configuration applied when opening a video.
#[derive(Debug, Clone, Copy)]
pub struct VideoOpenOptions {
    pub autoplay: bool,
    pub looping: bool,
    pub muted: bool,
    pub volume: f32,
}

impl Default for VideoOpenOptions {
    fn default() -> Self {
        Self {
            autoplay: true,
            looping: true,
            muted: false,
            volume: 1.0,
        }
    }
}

/// Lifecycle state of an active video player session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoLoadState {
    Loading,
    Ready,
    Error,
}

/// Categorized error reported by the video player backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoErrorKind {
    PasswordRequired,
    WrongPassword,
    Other,
}

/// Thread-safe playback state snapshot polled by the UI thread.
#[derive(Debug, Clone)]
pub struct VideoSnapshot {
    pub state: VideoLoadState,
    pub playing: bool,
    pub ended: bool,
    pub looping: bool,
    pub muted: bool,
    pub volume: f32,
    pub current_time: f64,
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub error: Option<String>,
    pub error_kind: Option<VideoErrorKind>,
}

/// Asynchronous inline video player backed by Windows Media Foundation on Windows.
pub struct VideoPlayer {
    #[cfg(windows)]
    inner: windows_mf::MfVideoPlayer,
}

impl VideoPlayer {
    /// Opens `input` asynchronously and invokes `on_update` whenever frames or playback state change.
    pub fn open(
        input: VideoInput,
        options: VideoOpenOptions,
        on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        #[cfg(windows)]
        {
            Self {
                inner: windows_mf::MfVideoPlayer::open(input, options, on_update),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (input, options);
            on_update();
            Self {}
        }
    }

    /// Returns the latest playback state snapshot.
    pub fn snapshot(&self) -> VideoSnapshot {
        #[cfg(windows)]
        {
            self.inner.snapshot()
        }
        #[cfg(not(windows))]
        {
            VideoSnapshot {
                state: VideoLoadState::Error,
                playing: false,
                ended: false,
                looping: false,
                muted: false,
                volume: 1.0,
                current_time: 0.0,
                duration: 0.0,
                width: 0,
                height: 0,
                has_audio: false,
                error: Some("Video playback is only supported on Windows".to_owned()),
                error_kind: Some(VideoErrorKind::Other),
            }
        }
    }

    /// Takes the most recently decoded RGBA8 video frame if a new frame is available.
    pub fn take_latest_frame(&self) -> Option<Arc<DecodedFrame>> {
        #[cfg(windows)]
        {
            self.inner.take_latest_frame()
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Starts or resumes playback.
    #[allow(dead_code)]
    pub fn play(&self) {
        #[cfg(windows)]
        self.inner.play();
    }

    /// Pauses playback.
    #[allow(dead_code)]
    pub fn pause(&self) {
        #[cfg(windows)]
        self.inner.pause();
    }

    /// Toggles between playing and paused, restarting from `0.0` if playback already ended.
    pub fn toggle_play(&self) {
        #[cfg(windows)]
        self.inner.toggle_play();
    }

    /// Seeks to `seconds` within the video timeline.
    pub fn seek(&self, seconds: f64) {
        #[cfg(windows)]
        self.inner.seek(seconds);
    }

    /// Seeks relative to the current playback position by `delta_secs`.
    pub fn seek_relative(&self, delta_secs: f64) {
        #[cfg(windows)]
        self.inner.seek_relative(delta_secs);
    }

    /// Steps one frame forward (`true`) or backward (`false`) while paused.
    pub fn step_frame(&self, forward: bool) {
        #[cfg(windows)]
        self.inner.step_frame(forward);
    }

    /// Sets audio mute state.
    pub fn set_muted(&self, muted: bool) {
        #[cfg(windows)]
        self.inner.set_muted(muted);
    }

    /// Sets audio output volume in `0.0..=1.0`.
    pub fn set_volume(&self, volume: f32) {
        #[cfg(windows)]
        self.inner.set_volume(volume);
    }

    /// Enables or disables seamless playback looping.
    pub fn set_looping(&self, looping: bool) {
        #[cfg(windows)]
        self.inner.set_looping(looping);
    }

    /// Signals shutdown without blocking for worker thread exit.
    pub fn begin_shutdown(&self) {
        #[cfg(windows)]
        self.inner.begin_shutdown();
    }

    /// Returns true once the background worker thread has exited.
    pub fn is_finished(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.is_finished()
        }
        #[cfg(not(windows))]
        {
            true
        }
    }

    /// Signals shutdown and waits for the worker thread to close all OS file handles.
    pub fn shutdown_blocking(&mut self) {
        #[cfg(windows)]
        self.inner.shutdown_blocking();
    }
}
