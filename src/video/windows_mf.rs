use std::collections::VecDeque;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppPBGRA,
    IWICBitmap, IWICImagingFactory, WICBitmapCacheOnDemand, WICRect,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFByteStream, IMFMediaEngine, IMFMediaEngineClassFactory,
    IMFMediaEngineEx, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl, MF_ACCESSMODE_READ,
    MF_FILEFLAGS_NONE, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_ERR_ABORTED,
    MF_MEDIA_ENGINE_ERR_DECODE, MF_MEDIA_ENGINE_ERR_ENCRYPTED, MF_MEDIA_ENGINE_ERR_NETWORK,
    MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED, MF_MEDIA_ENGINE_EVENT, MF_MEDIA_ENGINE_EVENT_CANPLAY,
    MF_MEDIA_ENGINE_EVENT_DURATIONCHANGE, MF_MEDIA_ENGINE_EVENT_ENDED, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY, MF_MEDIA_ENGINE_EVENT_FORMATCHANGE,
    MF_MEDIA_ENGINE_EVENT_FRAMESTEPCOMPLETED, MF_MEDIA_ENGINE_EVENT_LOADEDDATA,
    MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_EVENT_PAUSE, MF_MEDIA_ENGINE_EVENT_PLAY,
    MF_MEDIA_ENGINE_EVENT_PLAYING, MF_MEDIA_ENGINE_EVENT_SEEKED, MF_MEDIA_ENGINE_EVENT_TIMEUPDATE,
    MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_VERSION, MFARGB,
    MFCreateAttributes, MFCreateFile, MFCreateMFByteStreamOnStream, MFSTARTUP_FULL, MFShutdown,
    MFStartup, MFVideoNormalizedRect,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{BSTR, GUID, Interface, PCWSTR, implement};

use crate::codec::{DecodedFrame, MAX_DECODED_IMAGE_BYTES, check_frame_byte_limit};
use crate::source::SourceError;

use super::{VideoErrorKind, VideoInput, VideoLoadState, VideoOpenOptions, VideoSnapshot};

const ACTIVE_TICK_WAIT: Duration = Duration::from_millis(8);
const TIME_UPDATE_INTERVAL: Duration = Duration::from_millis(100);
const FRAME_STEP_FALLBACK_SECS: f64 = 1.0 / 30.0;

#[derive(Debug, Clone, Copy)]
enum PlayerCommand {
    Play,
    Pause,
    TogglePlay,
    Seek(f64),
    SeekRelative(f64),
    StepFrame(bool),
    SetMuted(bool),
    SetVolume(f32),
    SetLooping(bool),
}

#[derive(Debug, Clone, Copy)]
struct MfEventItem {
    event: u32,
    param1: usize,
    param2: u32,
}

struct SharedPlayerState {
    snapshot: Mutex<VideoSnapshot>,
    latest_frame: Mutex<Option<Arc<DecodedFrame>>>,
    commands: Mutex<VecDeque<PlayerCommand>>,
    mf_events: Mutex<VecDeque<MfEventItem>>,
    shutdown: Arc<AtomicBool>,
    wake_mutex: Mutex<()>,
    wake_cv: Condvar,
}

impl SharedPlayerState {
    fn wake(&self) {
        let _guard = self.wake_mutex.lock();
        self.wake_cv.notify_all();
    }

    fn push_command(&self, cmd: PlayerCommand) {
        if self.shutdown.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut guard) = self.commands.lock() {
            guard.push_back(cmd);
        }
        self.wake();
    }
}

#[implement(IMFMediaEngineNotify)]
struct MediaEngineNotify {
    shared: Arc<SharedPlayerState>,
}

impl IMFMediaEngineNotify_Impl for MediaEngineNotify_Impl {
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> windows::core::Result<()> {
        if let Ok(mut guard) = self.shared.mf_events.lock() {
            guard.push_back(MfEventItem {
                event,
                param1,
                param2,
            });
        }
        self.shared.wake();
        Ok(())
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn acquire() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("COM initialization failed: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct MfGuard;

impl MfGuard {
    fn acquire() -> Result<Self, String> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .map_err(|err| format!("Media Foundation startup failed: {err}"))?;
        Ok(Self)
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

struct WicFrameGrabber {
    factory: IWICImagingFactory,
    bitmap: Option<(u32, u32, GUID, IWICBitmap)>,
    preferred_format: GUID,
    fallback_tried: bool,
}

impl WicFrameGrabber {
    fn new() -> Result<Self, String> {
        let factory: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .map_err(|err| format!("failed to create WIC imaging factory: {err}"))?;
        Ok(Self {
            factory,
            bitmap: None,
            preferred_format: GUID_WICPixelFormat32bppBGRA,
            fallback_tried: false,
        })
    }

    fn ensure_bitmap(
        &mut self,
        width: u32,
        height: u32,
        format: GUID,
    ) -> Result<&IWICBitmap, String> {
        let needs_new = match &self.bitmap {
            Some((bw, bh, bf, _)) => *bw != width || *bh != height || *bf != format,
            None => true,
        };
        if needs_new {
            let bmp = unsafe {
                self.factory
                    .CreateBitmap(width, height, &format, WICBitmapCacheOnDemand)
            }
            .map_err(|err| format!("failed to allocate video frame bitmap: {err}"))?;
            self.bitmap = Some((width, height, format, bmp));
        }
        Ok(&self.bitmap.as_ref().expect("bitmap initialized").3)
    }

    fn grab_frame(&mut self, engine: &IMFMediaEngine) -> Result<Option<DecodedFrame>, String> {
        let mut width = 0u32;
        let mut height = 0u32;
        if unsafe { engine.GetNativeVideoSize(Some(&mut width), Some(&mut height)) }.is_err()
            || width == 0
            || height == 0
        {
            return Ok(None);
        }

        check_frame_byte_limit(width, height, MAX_DECODED_IMAGE_BYTES)?;

        let src_rect = MFVideoNormalizedRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
        let dst_rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        let border_clr = MFARGB {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbAlpha: 255,
        };

        let fmt = self.preferred_format;
        let transfer_res = {
            let bmp = self.ensure_bitmap(width, height, fmt)?;
            unsafe { engine.TransferVideoFrame(bmp, Some(&src_rect), &dst_rect, Some(&border_clr)) }
        };

        if let Err(first_err) = transfer_res {
            if !self.fallback_tried && self.preferred_format == GUID_WICPixelFormat32bppBGRA {
                self.fallback_tried = true;
                let fallback_fmt = GUID_WICPixelFormat32bppPBGRA;
                let bmp = self.ensure_bitmap(width, height, fallback_fmt)?;
                unsafe {
                    engine.TransferVideoFrame(bmp, Some(&src_rect), &dst_rect, Some(&border_clr))
                }
                .map_err(|err| format!("TransferVideoFrame failed: {err} (after {first_err})"))?;
                self.preferred_format = fallback_fmt;
            } else {
                return Err(format!("TransferVideoFrame failed: {first_err}"));
            }
        }

        let bmp = &self.bitmap.as_ref().expect("bitmap exists").3;
        let copy_rect = WICRect {
            X: 0,
            Y: 0,
            Width: width as i32,
            Height: height as i32,
        };
        let w_usize = width as usize;
        let h_usize = height as usize;
        let row_bytes = w_usize
            .checked_mul(4)
            .ok_or_else(|| "video row byte size overflow".to_owned())?;
        let row_bytes_u32 =
            u32::try_from(row_bytes).map_err(|_| "video row stride exceeds u32".to_owned())?;
        let total_bytes = row_bytes
            .checked_mul(h_usize)
            .ok_or_else(|| "video frame buffer size overflow".to_owned())?;
        let mut rgba = vec![0u8; total_bytes];
        unsafe { bmp.CopyPixels(&copy_rect, row_bytes_u32, &mut rgba) }
            .map_err(|err| format!("failed to copy video frame pixels: {err}"))?;

        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            // Force opaque alpha so decoders leaving XRGB alpha at 0 do not show checkerboard.
            px[3] = 255;
        }

        Ok(Some(DecodedFrame {
            width,
            height,
            rgba,
            delay: Duration::ZERO,
        }))
    }
}

pub(super) struct MfVideoPlayer {
    shared: Arc<SharedPlayerState>,
    worker: Option<JoinHandle<()>>,
}

impl MfVideoPlayer {
    pub(super) fn open(
        input: VideoInput,
        options: VideoOpenOptions,
        on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let clamped_vol = options.volume.clamp(0.0, 1.0);
        let initial_snapshot = VideoSnapshot {
            state: VideoLoadState::Loading,
            playing: false,
            ended: false,
            looping: options.looping,
            muted: options.muted,
            volume: clamped_vol,
            current_time: 0.0,
            duration: 0.0,
            width: 0,
            height: 0,
            has_audio: false,
            error: None,
            error_kind: None,
        };
        let shared = Arc::new(SharedPlayerState {
            snapshot: Mutex::new(initial_snapshot),
            latest_frame: Mutex::new(None),
            commands: Mutex::new(VecDeque::new()),
            mf_events: Mutex::new(VecDeque::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
            wake_mutex: Mutex::new(()),
            wake_cv: Condvar::new(),
        });

        let shared_worker = Arc::clone(&shared);
        let on_update_worker = Arc::clone(&on_update);
        let worker = std::thread::Builder::new()
            .name("quicklime-video".to_owned())
            .spawn(move || {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_mf_worker(&shared_worker, input, options, &on_update_worker);
                }));
                if res.is_err() && !shared_worker.shutdown.load(Ordering::Acquire) {
                    set_error_snapshot(
                        &shared_worker,
                        VideoErrorKind::Other,
                        "Video engine encountered an unexpected internal error".to_owned(),
                    );
                    on_update_worker();
                }
            })
            .ok();

        if worker.is_none() {
            set_error_snapshot(
                &shared,
                VideoErrorKind::Other,
                "Failed to start video playback thread".to_owned(),
            );
            on_update();
        }

        Self { shared, worker }
    }

    pub(super) fn snapshot(&self) -> VideoSnapshot {
        self.shared
            .snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    pub(super) fn take_latest_frame(&self) -> Option<Arc<DecodedFrame>> {
        self.shared
            .latest_frame
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    pub(super) fn play(&self) {
        self.shared.push_command(PlayerCommand::Play);
    }

    pub(super) fn pause(&self) {
        self.shared.push_command(PlayerCommand::Pause);
    }

    pub(super) fn toggle_play(&self) {
        self.shared.push_command(PlayerCommand::TogglePlay);
    }

    pub(super) fn seek(&self, seconds: f64) {
        if seconds.is_finite() {
            self.shared
                .push_command(PlayerCommand::Seek(seconds.max(0.0)));
        }
    }

    pub(super) fn seek_relative(&self, delta_secs: f64) {
        if delta_secs.is_finite() {
            self.shared
                .push_command(PlayerCommand::SeekRelative(delta_secs));
        }
    }

    pub(super) fn step_frame(&self, forward: bool) {
        self.shared.push_command(PlayerCommand::StepFrame(forward));
    }

    pub(super) fn set_muted(&self, muted: bool) {
        self.shared.push_command(PlayerCommand::SetMuted(muted));
    }

    pub(super) fn set_volume(&self, volume: f32) {
        self.shared
            .push_command(PlayerCommand::SetVolume(volume.clamp(0.0, 1.0)));
    }

    pub(super) fn set_looping(&self, looping: bool) {
        self.shared.push_command(PlayerCommand::SetLooping(looping));
    }

    pub(super) fn begin_shutdown(&self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.wake();
    }

    pub(super) fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub(super) fn shutdown_blocking(&mut self) {
        self.begin_shutdown();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MfVideoPlayer {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.wake();
    }
}

fn set_error_snapshot(shared: &SharedPlayerState, kind: VideoErrorKind, msg: String) {
    if let Ok(mut snap) = shared.snapshot.lock() {
        snap.state = VideoLoadState::Error;
        snap.playing = false;
        snap.error = Some(msg);
        snap.error_kind = Some(kind);
    }
}

fn run_mf_worker(
    shared: &Arc<SharedPlayerState>,
    input: VideoInput,
    options: VideoOpenOptions,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) {
    let _com = match ComGuard::acquire() {
        Ok(guard) => guard,
        Err(err) => {
            set_error_snapshot(shared, VideoErrorKind::Other, err);
            on_update();
            return;
        }
    };
    let _mf = match MfGuard::acquire() {
        Ok(guard) => guard,
        Err(err) => {
            set_error_snapshot(shared, VideoErrorKind::Other, err);
            on_update();
            return;
        }
    };

    if shared.shutdown.load(Ordering::Acquire) {
        return;
    }

    let mut grabber = match WicFrameGrabber::new() {
        Ok(g) => g,
        Err(err) => {
            set_error_snapshot(shared, VideoErrorKind::Other, err);
            on_update();
            return;
        }
    };

    let notify_unknown: IMFMediaEngineNotify = MediaEngineNotify {
        shared: Arc::clone(shared),
    }
    .into();

    let (engine, engine_ex) = match create_media_engine(&notify_unknown, options) {
        Ok(pair) => pair,
        Err(err) => {
            set_error_snapshot(shared, VideoErrorKind::Other, err);
            on_update();
            return;
        }
    };

    let mut active_byte_stream = match open_source_into_engine(shared, &engine_ex, input) {
        Ok(bs) => Some(bs),
        Err((kind, err)) => {
            if !shared.shutdown.load(Ordering::Acquire) {
                set_error_snapshot(shared, kind, err);
                on_update();
            }
            None
        }
    };

    let mut last_time_notify = Instant::now();
    let mut autoplay_pending = options.autoplay;
    let mut has_first_frame = false;

    while active_byte_stream.is_some() && !shared.shutdown.load(Ordering::Acquire) {
        let mut notify_ui = false;
        let mut force_frame_grab = false;
        let mut terminal_error = false;

        let events: Vec<MfEventItem> = shared
            .mf_events
            .lock()
            .map(|mut g| g.drain(..).collect())
            .unwrap_or_default();

        for item in events {
            let ev = MF_MEDIA_ENGINE_EVENT(item.event as i32);
            match ev {
                MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => {
                    if !unsafe { engine.HasVideo().as_bool() } {
                        let _ = unsafe { engine.Pause() };
                        autoplay_pending = false;
                        set_error_snapshot(
                            shared,
                            VideoErrorKind::Other,
                            "File contains no supported video stream".to_owned(),
                        );
                        terminal_error = true;
                        notify_ui = true;
                    } else {
                        if let Ok(mut snap) = shared.snapshot.lock() {
                            snap.has_audio = unsafe { engine.HasAudio().as_bool() };
                        }
                        notify_ui = true;
                    }
                }
                MF_MEDIA_ENGINE_EVENT_LOADEDDATA
                | MF_MEDIA_ENGINE_EVENT_CANPLAY
                | MF_MEDIA_ENGINE_EVENT_FORMATCHANGE => {
                    if unsafe { engine.HasVideo().as_bool() } {
                        if autoplay_pending && ev == MF_MEDIA_ENGINE_EVENT_CANPLAY {
                            autoplay_pending = false;
                            let _ = unsafe { engine.Play() };
                        }
                        notify_ui = true;
                    } else if ev == MF_MEDIA_ENGINE_EVENT_CANPLAY {
                        let _ = unsafe { engine.Pause() };
                        autoplay_pending = false;
                        set_error_snapshot(
                            shared,
                            VideoErrorKind::Other,
                            "File contains no supported video stream".to_owned(),
                        );
                        terminal_error = true;
                        notify_ui = true;
                    }
                }
                MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY => {
                    has_first_frame = true;
                    if unsafe { engine.HasVideo().as_bool() } {
                        if autoplay_pending {
                            autoplay_pending = false;
                            let _ = unsafe { engine.Play() };
                        }
                        force_frame_grab = true;
                        notify_ui = true;
                    }
                }
                MF_MEDIA_ENGINE_EVENT_SEEKED | MF_MEDIA_ENGINE_EVENT_FRAMESTEPCOMPLETED => {
                    if has_first_frame && unsafe { engine.HasVideo().as_bool() } {
                        force_frame_grab = true;
                        notify_ui = true;
                    }
                }
                MF_MEDIA_ENGINE_EVENT_PLAY
                | MF_MEDIA_ENGINE_EVENT_PLAYING
                | MF_MEDIA_ENGINE_EVENT_PAUSE
                | MF_MEDIA_ENGINE_EVENT_ENDED
                | MF_MEDIA_ENGINE_EVENT_DURATIONCHANGE => {
                    notify_ui = true;
                }
                MF_MEDIA_ENGINE_EVENT_TIMEUPDATE => {
                    if last_time_notify.elapsed() >= TIME_UPDATE_INTERVAL {
                        notify_ui = true;
                    }
                }
                MF_MEDIA_ENGINE_EVENT_ERROR => {
                    let _ = unsafe { engine.Pause() };
                    autoplay_pending = false;
                    let msg = describe_mf_error(&engine, item.param1, item.param2);
                    set_error_snapshot(shared, VideoErrorKind::Other, msg);
                    terminal_error = true;
                    notify_ui = true;
                }
                _ => {}
            }
        }

        if terminal_error {
            on_update();
            break;
        }

        let cmds: Vec<PlayerCommand> = shared
            .commands
            .lock()
            .map(|mut g| g.drain(..).collect())
            .unwrap_or_default();

        for cmd in cmds {
            match cmd {
                PlayerCommand::Play => {
                    autoplay_pending = false;
                    if unsafe { engine.IsEnded().as_bool() } {
                        let _ = unsafe { engine.SetCurrentTime(0.0) };
                    }
                    let _ = unsafe { engine.Play() };
                    notify_ui = true;
                }
                PlayerCommand::Pause => {
                    autoplay_pending = false;
                    let _ = unsafe { engine.Pause() };
                    notify_ui = true;
                }
                PlayerCommand::TogglePlay => {
                    autoplay_pending = false;
                    let is_paused = unsafe { engine.IsPaused().as_bool() };
                    let is_ended = unsafe { engine.IsEnded().as_bool() };
                    if is_paused || is_ended {
                        if is_ended {
                            let _ = unsafe { engine.SetCurrentTime(0.0) };
                        }
                        let _ = unsafe { engine.Play() };
                    } else {
                        let _ = unsafe { engine.Pause() };
                    }
                    notify_ui = true;
                }
                PlayerCommand::Seek(secs) => {
                    let dur = unsafe { engine.GetDuration() };
                    let target = if dur.is_finite() && dur > 0.0 {
                        secs.clamp(0.0, dur)
                    } else {
                        secs.max(0.0)
                    };
                    let _ = unsafe { engine.SetCurrentTime(target) };
                    notify_ui = true;
                }
                PlayerCommand::SeekRelative(delta) => {
                    let cur = unsafe { engine.GetCurrentTime() };
                    let base = if cur.is_finite() { cur } else { 0.0 };
                    let dur = unsafe { engine.GetDuration() };
                    let target = if dur.is_finite() && dur > 0.0 {
                        (base + delta).clamp(0.0, dur)
                    } else {
                        (base + delta).max(0.0)
                    };
                    let _ = unsafe { engine.SetCurrentTime(target) };
                    notify_ui = true;
                }
                PlayerCommand::StepFrame(forward) => {
                    if !unsafe { engine.IsPaused().as_bool() } {
                        let _ = unsafe { engine.Pause() };
                    }
                    let step_res = unsafe { engine_ex.FrameStep(forward) };
                    if step_res.is_err() {
                        let cur = unsafe { engine.GetCurrentTime() };
                        let base = if cur.is_finite() { cur } else { 0.0 };
                        let delta = if forward {
                            FRAME_STEP_FALLBACK_SECS
                        } else {
                            -FRAME_STEP_FALLBACK_SECS
                        };
                        let dur = unsafe { engine.GetDuration() };
                        let target = if dur.is_finite() && dur > 0.0 {
                            (base + delta).clamp(0.0, dur)
                        } else {
                            (base + delta).max(0.0)
                        };
                        let _ = unsafe { engine.SetCurrentTime(target) };
                    }
                    notify_ui = true;
                }
                PlayerCommand::SetMuted(muted) => {
                    let _ = unsafe { engine.SetMuted(muted) };
                    if let Ok(mut snap) = shared.snapshot.lock() {
                        snap.muted = muted;
                    }
                    notify_ui = true;
                }
                PlayerCommand::SetVolume(vol) => {
                    let v = vol.clamp(0.0, 1.0);
                    let _ = unsafe { engine.SetVolume(f64::from(v)) };
                    if let Ok(mut snap) = shared.snapshot.lock() {
                        snap.volume = v;
                    }
                    notify_ui = true;
                }
                PlayerCommand::SetLooping(looping) => {
                    let _ = unsafe { engine.SetLoop(looping) };
                    if let Ok(mut snap) = shared.snapshot.lock() {
                        snap.looping = looping;
                    }
                    notify_ui = true;
                }
            }
        }

        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }

        // Call raw OnVideoStreamTick because windows 0.62's generated `.map(|| pts)` treats S_FALSE as Ok.
        let mut pts = 0i64;
        let tick_hr = unsafe {
            (Interface::vtable(&engine).OnVideoStreamTick)(Interface::as_raw(&engine), &mut pts)
        };
        let has_new_tick = tick_hr == S_OK;

        if (has_new_tick || force_frame_grab) && unsafe { engine.HasVideo().as_bool() } {
            match grabber.grab_frame(&engine) {
                Ok(Some(frame)) => {
                    has_first_frame = true;
                    if let Ok(mut snap) = shared.snapshot.lock() {
                        snap.width = frame.width;
                        snap.height = frame.height;
                        if snap.state == VideoLoadState::Loading {
                            snap.state = VideoLoadState::Ready;
                        }
                    }
                    if let Ok(mut latest) = shared.latest_frame.lock() {
                        *latest = Some(Arc::new(frame));
                    }
                    notify_ui = true;
                }
                Ok(None) => {}
                Err(err) => {
                    let _ = unsafe { engine.Pause() };
                    autoplay_pending = false;
                    set_error_snapshot(shared, VideoErrorKind::Other, err);
                    terminal_error = true;
                }
            }
        }

        if terminal_error {
            on_update();
            break;
        }

        let (is_loading, is_playing, is_seeking) = sync_snapshot_from_engine(shared, &engine);
        if !is_loading && is_playing && last_time_notify.elapsed() >= TIME_UPDATE_INTERVAL {
            notify_ui = true;
        }

        if notify_ui {
            last_time_notify = Instant::now();
            on_update();
        }

        let should_poll_active =
            !shared.shutdown.load(Ordering::Acquire) && (is_playing || is_loading || is_seeking);

        if let Ok(guard) = shared.wake_mutex.lock() {
            let has_pending = shared.commands.lock().is_ok_and(|g| !g.is_empty())
                || shared.mf_events.lock().is_ok_and(|g| !g.is_empty());
            if !has_pending && !shared.shutdown.load(Ordering::Acquire) {
                if should_poll_active {
                    drop(shared.wake_cv.wait_timeout(guard, ACTIVE_TICK_WAIT));
                } else {
                    drop(shared.wake_cv.wait(guard));
                }
            }
        }
    }

    // Strict COM/MF teardown order: shut down engine, drop all COM interfaces, then MFShutdown -> CoUninitialize.
    unsafe {
        let _ = engine.Pause();
        let _ = engine.Shutdown();
    }
    drop(active_byte_stream.take());
    drop(grabber);
    drop(engine_ex);
    drop(engine);
    drop(notify_unknown);
}

fn create_media_engine(
    notify: &IMFMediaEngineNotify,
    options: VideoOpenOptions,
) -> Result<(IMFMediaEngine, IMFMediaEngineEx), String> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2)
            .map_err(|err| format!("failed to create Media Foundation attributes: {err}"))?;
        let attrs = attrs.ok_or_else(|| "MFCreateAttributes returned null".to_owned())?;

        attrs
            .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, notify)
            .map_err(|err| format!("failed to attach Media Engine callback: {err}"))?;
        attrs
            .SetUINT32(
                &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
            )
            .map_err(|err| format!("failed to set video output format: {err}"))?;

        let factory: IMFMediaEngineClassFactory =
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|err| format!("failed to create Media Engine factory: {err}"))?;

        let engine = factory
            .CreateInstance(0, &attrs)
            .map_err(|err| format!("failed to create Media Engine instance: {err}"))?;
        let engine_ex: IMFMediaEngineEx = engine
            .cast()
            .map_err(|err| format!("failed to query IMFMediaEngineEx: {err}"))?;

        let _ = engine.SetMuted(options.muted);
        let _ = engine.SetVolume(f64::from(options.volume.clamp(0.0, 1.0)));
        let _ = engine.SetLoop(options.looping);
        let _ = engine.SetAutoPlay(false);

        Ok((engine, engine_ex))
    }
}

fn open_source_into_engine(
    shared: &SharedPlayerState,
    engine_ex: &IMFMediaEngineEx,
    input: VideoInput,
) -> Result<IMFByteStream, (VideoErrorKind, String)> {
    match input {
        VideoInput::FilePath(path) => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| "mp4".to_owned());
            let byte_stream =
                open_file_byte_stream(&path).map_err(|err| (VideoErrorKind::Other, err))?;
            if shared.shutdown.load(Ordering::Acquire) {
                return Err((VideoErrorKind::Other, "cancelled".to_owned()));
            }
            let url = BSTR::from(format!("file:///media.{ext}"));
            unsafe { engine_ex.SetSourceFromByteStream(&byte_stream, &url) }.map_err(|err| {
                (
                    VideoErrorKind::Other,
                    format!("failed to open video stream: {err}"),
                )
            })?;
            Ok(byte_stream)
        }
        VideoInput::ArchiveEntry {
            source,
            index,
            extension,
        } => {
            if shared.shutdown.load(Ordering::Acquire) {
                return Err((VideoErrorKind::Other, "cancelled".to_owned()));
            }
            let bytes = source
                .read_bytes_cancellable(index, &shared.shutdown)
                .map_err(|err| {
                    let kind = match &err {
                        SourceError::PasswordRequired => VideoErrorKind::PasswordRequired,
                        SourceError::WrongPassword => VideoErrorKind::WrongPassword,
                        _ => VideoErrorKind::Other,
                    };
                    (kind, err.to_string())
                })?;
            if shared.shutdown.load(Ordering::Acquire) {
                return Err((VideoErrorKind::Other, "cancelled".to_owned()));
            }
            if bytes.len() > u32::MAX as usize {
                return Err((
                    VideoErrorKind::Other,
                    "Archive video exceeds 4 GiB memory stream limit".to_owned(),
                ));
            }
            let mem_stream = unsafe { SHCreateMemStream(Some(&bytes)) }.ok_or_else(|| {
                (
                    VideoErrorKind::Other,
                    "failed to allocate memory stream for archive video".to_owned(),
                )
            })?;
            let byte_stream =
                unsafe { MFCreateMFByteStreamOnStream(&mem_stream) }.map_err(|err| {
                    (
                        VideoErrorKind::Other,
                        format!("failed to wrap archive video stream: {err}"),
                    )
                })?;
            let ext = if extension.is_empty() {
                "mp4"
            } else {
                extension.as_str()
            };
            let url = BSTR::from(format!("file:///media.{ext}"));
            unsafe { engine_ex.SetSourceFromByteStream(&byte_stream, &url) }.map_err(|err| {
                (
                    VideoErrorKind::Other,
                    format!("failed to open archive video stream: {err}"),
                )
            })?;
            Ok(byte_stream)
        }
    }
}

fn open_file_byte_stream(path: &Path) -> Result<IMFByteStream, String> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    unsafe {
        MFCreateFile(
            MF_ACCESSMODE_READ,
            MF_OPENMODE_FAIL_IF_NOT_EXIST,
            MF_FILEFLAGS_NONE,
            PCWSTR(wide.as_ptr()),
        )
    }
    .map_err(|err| format!("failed to open {}: {err}", path.display()))
}

fn sync_snapshot_from_engine(
    shared: &SharedPlayerState,
    engine: &IMFMediaEngine,
) -> (bool, bool, bool) {
    let is_paused = unsafe { engine.IsPaused().as_bool() };
    let is_ended = unsafe { engine.IsEnded().as_bool() };
    let is_seeking = unsafe { engine.IsSeeking().as_bool() };
    let cur = unsafe { engine.GetCurrentTime() };
    let dur = unsafe { engine.GetDuration() };
    let has_audio = unsafe { engine.HasAudio().as_bool() };
    let mut nw = 0u32;
    let mut nh = 0u32;
    let _ = unsafe { engine.GetNativeVideoSize(Some(&mut nw), Some(&mut nh)) };

    let mut is_loading = false;
    let mut is_playing = false;
    if let Ok(mut snap) = shared.snapshot.lock() {
        snap.ended = is_ended;
        snap.playing = snap.state == VideoLoadState::Ready && !is_paused && !is_ended;
        snap.has_audio = has_audio;
        if cur.is_finite() && cur >= 0.0 {
            snap.current_time = cur;
        }
        if dur.is_finite() && dur > 0.0 {
            snap.duration = dur;
        }
        if nw > 0 && nh > 0 && snap.width == 0 {
            snap.width = nw;
            snap.height = nh;
        }
        is_loading = snap.state == VideoLoadState::Loading;
        is_playing = snap.playing;
    }
    (is_loading, is_playing, is_seeking)
}

fn describe_mf_error(engine: &IMFMediaEngine, param1: usize, param2: u32) -> String {
    let code = unsafe { engine.GetError() }
        .map(|err| unsafe { err.GetErrorCode() } as i32)
        .unwrap_or(param1 as i32);
    let hr = windows::core::HRESULT(param2 as i32);
    if code == MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED.0 {
        format!("Unsupported video container or codec ({hr:?})")
    } else if code == MF_MEDIA_ENGINE_ERR_DECODE.0 {
        format!("Video decode error ({hr:?})")
    } else if code == MF_MEDIA_ENGINE_ERR_ENCRYPTED.0 {
        "Encrypted video streams are not supported".to_owned()
    } else if code == MF_MEDIA_ENGINE_ERR_NETWORK.0 {
        format!("Video stream read error ({hr:?})")
    } else if code == MF_MEDIA_ENGINE_ERR_ABORTED.0 {
        "Video playback aborted".to_owned()
    } else {
        format!("Video playback failed (code {code}, {hr:?})")
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use crate::source::{EntryId, EntryMeta, ImageSource, SourceError};
    use crate::video::{VideoInput, VideoLoadState, VideoOpenOptions, VideoPlayer};

    // Valid 128x96 2.0s Baseline H.264 (yuv420p, solid green #22cc44) MP4 clip.
    const TINY_TEST_MP4: &[u8] = &[
        0x00, 0x00, 0x00, 0x20, 0x66, 0x74, 0x79, 0x70, 0x69, 0x73, 0x6f, 0x6d, 0x00, 0x00, 0x02,
        0x00, 0x69, 0x73, 0x6f, 0x6d, 0x69, 0x73, 0x6f, 0x32, 0x61, 0x76, 0x63, 0x31, 0x6d, 0x70,
        0x34, 0x31, 0x00, 0x00, 0x03, 0x9c, 0x6d, 0x6f, 0x6f, 0x76, 0x00, 0x00, 0x00, 0x6c, 0x6d,
        0x76, 0x68, 0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x03, 0xe8, 0x00, 0x00, 0x07, 0xd0, 0x00, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00,
        0x02, 0xc6, 0x74, 0x72, 0x61, 0x6b, 0x00, 0x00, 0x00, 0x5c, 0x74, 0x6b, 0x68, 0x64, 0x00,
        0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0xd0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00,
        0x00, 0x80, 0x00, 0x00, 0x00, 0x60, 0x00, 0x00, 0x00, 0x00, 0x00, 0x24, 0x65, 0x64, 0x74,
        0x73, 0x00, 0x00, 0x00, 0x1c, 0x65, 0x6c, 0x73, 0x74, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x07, 0xd0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x02, 0x3e, 0x6d, 0x64, 0x69, 0x61, 0x00, 0x00, 0x00, 0x20, 0x6d, 0x64, 0x68, 0x64,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3c,
        0x00, 0x00, 0x00, 0x78, 0x00, 0x55, 0xc4, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x68, 0x64,
        0x6c, 0x72, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x76, 0x69, 0x64, 0x65, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x56, 0x69, 0x64, 0x65,
        0x6f, 0x48, 0x61, 0x6e, 0x64, 0x6c, 0x65, 0x72, 0x00, 0x00, 0x00, 0x01, 0xe9, 0x6d, 0x69,
        0x6e, 0x66, 0x00, 0x00, 0x00, 0x14, 0x76, 0x6d, 0x68, 0x64, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x24, 0x64, 0x69, 0x6e, 0x66,
        0x00, 0x00, 0x00, 0x1c, 0x64, 0x72, 0x65, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x0c, 0x75, 0x72, 0x6c, 0x20, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x01, 0xa9, 0x73, 0x74, 0x62, 0x6c, 0x00, 0x00, 0x00, 0xb9, 0x73, 0x74, 0x73, 0x64, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xa9, 0x61, 0x76, 0x63, 0x31,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x60, 0x00, 0x48,
        0x00, 0x00, 0x00, 0x48, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x15, 0x4c, 0x61,
        0x76, 0x63, 0x36, 0x33, 0x2e, 0x32, 0x39, 0x2e, 0x31, 0x30, 0x30, 0x20, 0x6c, 0x69, 0x62,
        0x78, 0x32, 0x36, 0x34, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x18, 0xff, 0xff, 0x00, 0x00, 0x00, 0x2f, 0x61, 0x76, 0x63, 0x43, 0x01, 0x42, 0xc0, 0x0a,
        0xff, 0xe1, 0x00, 0x17, 0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x02, 0x0d, 0xb0, 0x11, 0x00, 0x00,
        0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x1e, 0x0f, 0x12, 0x26, 0x48, 0x01, 0x00, 0x05,
        0x68, 0xcb, 0x83, 0xcb, 0x20, 0x00, 0x00, 0x00, 0x10, 0x70, 0x61, 0x73, 0x70, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x14, 0x62, 0x74, 0x72, 0x74, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x50, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x18,
        0x73, 0x74, 0x74, 0x73, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x1e, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x14, 0x73, 0x74, 0x73, 0x73, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x1c, 0x73,
        0x74, 0x73, 0x63, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x8c, 0x73, 0x74, 0x73,
        0x7a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1e, 0x00, 0x00,
        0x02, 0xb1, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x0a, 0x00,
        0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a,
        0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00,
        0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00,
        0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00,
        0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a,
        0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00,
        0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00,
        0x00, 0x14, 0x73, 0x74, 0x63, 0x6f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x03, 0xcc, 0x00, 0x00, 0x00, 0x62, 0x75, 0x64, 0x74, 0x61, 0x00, 0x00, 0x00, 0x5a,
        0x6d, 0x65, 0x74, 0x61, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x21, 0x68, 0x64, 0x6c,
        0x72, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x6d, 0x64, 0x69, 0x72, 0x61, 0x70,
        0x70, 0x6c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2d,
        0x69, 0x6c, 0x73, 0x74, 0x00, 0x00, 0x00, 0x25, 0xa9, 0x74, 0x6f, 0x6f, 0x00, 0x00, 0x00,
        0x1d, 0x64, 0x61, 0x74, 0x61, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x4c, 0x61,
        0x76, 0x66, 0x36, 0x33, 0x2e, 0x32, 0x31, 0x2e, 0x31, 0x30, 0x30, 0x00, 0x00, 0x00, 0x08,
        0x66, 0x72, 0x65, 0x65, 0x00, 0x00, 0x03, 0xdc, 0x6d, 0x64, 0x61, 0x74, 0x00, 0x00, 0x02,
        0x71, 0x06, 0x05, 0xff, 0xff, 0x6d, 0xdc, 0x45, 0xe9, 0xbd, 0xe6, 0xd9, 0x48, 0xb7, 0x96,
        0x2c, 0xd8, 0x20, 0xd9, 0x23, 0xee, 0xef, 0x78, 0x32, 0x36, 0x34, 0x20, 0x2d, 0x20, 0x63,
        0x6f, 0x72, 0x65, 0x20, 0x31, 0x36, 0x35, 0x20, 0x72, 0x33, 0x32, 0x32, 0x33, 0x20, 0x30,
        0x34, 0x38, 0x30, 0x63, 0x62, 0x30, 0x20, 0x2d, 0x20, 0x48, 0x2e, 0x32, 0x36, 0x34, 0x2f,
        0x4d, 0x50, 0x45, 0x47, 0x2d, 0x34, 0x20, 0x41, 0x56, 0x43, 0x20, 0x63, 0x6f, 0x64, 0x65,
        0x63, 0x20, 0x2d, 0x20, 0x43, 0x6f, 0x70, 0x79, 0x6c, 0x65, 0x66, 0x74, 0x20, 0x32, 0x30,
        0x30, 0x33, 0x2d, 0x32, 0x30, 0x32, 0x35, 0x20, 0x2d, 0x20, 0x68, 0x74, 0x74, 0x70, 0x3a,
        0x2f, 0x2f, 0x77, 0x77, 0x77, 0x2e, 0x76, 0x69, 0x64, 0x65, 0x6f, 0x6c, 0x61, 0x6e, 0x2e,
        0x6f, 0x72, 0x67, 0x2f, 0x78, 0x32, 0x36, 0x34, 0x2e, 0x68, 0x74, 0x6d, 0x6c, 0x20, 0x2d,
        0x20, 0x6f, 0x70, 0x74, 0x69, 0x6f, 0x6e, 0x73, 0x3a, 0x20, 0x63, 0x61, 0x62, 0x61, 0x63,
        0x3d, 0x30, 0x20, 0x72, 0x65, 0x66, 0x3d, 0x33, 0x20, 0x64, 0x65, 0x62, 0x6c, 0x6f, 0x63,
        0x6b, 0x3d, 0x31, 0x3a, 0x30, 0x3a, 0x30, 0x20, 0x61, 0x6e, 0x61, 0x6c, 0x79, 0x73, 0x65,
        0x3d, 0x30, 0x78, 0x31, 0x3a, 0x30, 0x78, 0x31, 0x31, 0x31, 0x20, 0x6d, 0x65, 0x3d, 0x68,
        0x65, 0x78, 0x20, 0x73, 0x75, 0x62, 0x6d, 0x65, 0x3d, 0x37, 0x20, 0x70, 0x73, 0x79, 0x3d,
        0x31, 0x20, 0x70, 0x73, 0x79, 0x5f, 0x72, 0x64, 0x3d, 0x31, 0x2e, 0x30, 0x30, 0x3a, 0x30,
        0x2e, 0x30, 0x30, 0x20, 0x6d, 0x69, 0x78, 0x65, 0x64, 0x5f, 0x72, 0x65, 0x66, 0x3d, 0x31,
        0x20, 0x6d, 0x65, 0x5f, 0x72, 0x61, 0x6e, 0x67, 0x65, 0x3d, 0x31, 0x36, 0x20, 0x63, 0x68,
        0x72, 0x6f, 0x6d, 0x61, 0x5f, 0x6d, 0x65, 0x3d, 0x31, 0x20, 0x74, 0x72, 0x65, 0x6c, 0x6c,
        0x69, 0x73, 0x3d, 0x31, 0x20, 0x38, 0x78, 0x38, 0x64, 0x63, 0x74, 0x3d, 0x30, 0x20, 0x63,
        0x71, 0x6d, 0x3d, 0x30, 0x20, 0x64, 0x65, 0x61, 0x64, 0x7a, 0x6f, 0x6e, 0x65, 0x3d, 0x32,
        0x31, 0x2c, 0x31, 0x31, 0x20, 0x66, 0x61, 0x73, 0x74, 0x5f, 0x70, 0x73, 0x6b, 0x69, 0x70,
        0x3d, 0x31, 0x20, 0x63, 0x68, 0x72, 0x6f, 0x6d, 0x61, 0x5f, 0x71, 0x70, 0x5f, 0x6f, 0x66,
        0x66, 0x73, 0x65, 0x74, 0x3d, 0x2d, 0x32, 0x20, 0x74, 0x68, 0x72, 0x65, 0x61, 0x64, 0x73,
        0x3d, 0x33, 0x20, 0x6c, 0x6f, 0x6f, 0x6b, 0x61, 0x68, 0x65, 0x61, 0x64, 0x5f, 0x74, 0x68,
        0x72, 0x65, 0x61, 0x64, 0x73, 0x3d, 0x31, 0x20, 0x73, 0x6c, 0x69, 0x63, 0x65, 0x64, 0x5f,
        0x74, 0x68, 0x72, 0x65, 0x61, 0x64, 0x73, 0x3d, 0x30, 0x20, 0x6e, 0x72, 0x3d, 0x30, 0x20,
        0x64, 0x65, 0x63, 0x69, 0x6d, 0x61, 0x74, 0x65, 0x3d, 0x31, 0x20, 0x69, 0x6e, 0x74, 0x65,
        0x72, 0x6c, 0x61, 0x63, 0x65, 0x64, 0x3d, 0x30, 0x20, 0x62, 0x6c, 0x75, 0x72, 0x61, 0x79,
        0x5f, 0x63, 0x6f, 0x6d, 0x70, 0x61, 0x74, 0x3d, 0x30, 0x20, 0x63, 0x6f, 0x6e, 0x73, 0x74,
        0x72, 0x61, 0x69, 0x6e, 0x65, 0x64, 0x5f, 0x69, 0x6e, 0x74, 0x72, 0x61, 0x3d, 0x30, 0x20,
        0x62, 0x66, 0x72, 0x61, 0x6d, 0x65, 0x73, 0x3d, 0x30, 0x20, 0x77, 0x65, 0x69, 0x67, 0x68,
        0x74, 0x70, 0x3d, 0x30, 0x20, 0x6b, 0x65, 0x79, 0x69, 0x6e, 0x74, 0x3d, 0x32, 0x35, 0x30,
        0x20, 0x6b, 0x65, 0x79, 0x69, 0x6e, 0x74, 0x5f, 0x6d, 0x69, 0x6e, 0x3d, 0x31, 0x35, 0x20,
        0x73, 0x63, 0x65, 0x6e, 0x65, 0x63, 0x75, 0x74, 0x3d, 0x34, 0x30, 0x20, 0x69, 0x6e, 0x74,
        0x72, 0x61, 0x5f, 0x72, 0x65, 0x66, 0x72, 0x65, 0x73, 0x68, 0x3d, 0x30, 0x20, 0x72, 0x63,
        0x5f, 0x6c, 0x6f, 0x6f, 0x6b, 0x61, 0x68, 0x65, 0x61, 0x64, 0x3d, 0x34, 0x30, 0x20, 0x72,
        0x63, 0x3d, 0x63, 0x72, 0x66, 0x20, 0x6d, 0x62, 0x74, 0x72, 0x65, 0x65, 0x3d, 0x31, 0x20,
        0x63, 0x72, 0x66, 0x3d, 0x32, 0x33, 0x2e, 0x30, 0x20, 0x71, 0x63, 0x6f, 0x6d, 0x70, 0x3d,
        0x30, 0x2e, 0x36, 0x30, 0x20, 0x71, 0x70, 0x6d, 0x69, 0x6e, 0x3d, 0x30, 0x20, 0x71, 0x70,
        0x6d, 0x61, 0x78, 0x3d, 0x36, 0x39, 0x20, 0x71, 0x70, 0x73, 0x74, 0x65, 0x70, 0x3d, 0x34,
        0x20, 0x69, 0x70, 0x5f, 0x72, 0x61, 0x74, 0x69, 0x6f, 0x3d, 0x31, 0x2e, 0x34, 0x30, 0x20,
        0x61, 0x71, 0x3d, 0x31, 0x3a, 0x31, 0x2e, 0x30, 0x30, 0x00, 0x80, 0x00, 0x00, 0x00, 0x38,
        0x65, 0x88, 0x84, 0x0e, 0xf1, 0x18, 0xa0, 0x00, 0x20, 0x99, 0x1c, 0x00, 0x04, 0x5c, 0x63,
        0x80, 0x00, 0x96, 0x7c, 0x9c, 0x9c, 0x9c, 0x9c, 0x9c, 0x9c, 0x9d, 0x75, 0xd7, 0x5d, 0x75,
        0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75,
        0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x5e, 0x00, 0x00, 0x00, 0x06,
        0x41, 0x9a, 0x38, 0x1d, 0xe0, 0xc6, 0x00, 0x00, 0x00, 0x07, 0x41, 0x9a, 0x54, 0x07, 0x78,
        0x31, 0x80, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9a, 0x60, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9a, 0x80, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9a, 0xa0, 0x3b,
        0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9a, 0xc0, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9a, 0xe0, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0x00, 0x3b,
        0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0x20, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9b, 0x40, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0x60, 0x3b,
        0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0x80, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9b, 0xa0, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0xc0, 0x3b,
        0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0xe0, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9a, 0x00, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9a, 0x20, 0x3b,
        0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9a, 0x40, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9a, 0x60, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9a, 0x80, 0x3b,
        0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9a, 0xa0, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9a, 0xc0, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9a, 0xe0, 0x3b,
        0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0x00, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9b, 0x20, 0x3b, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0x40, 0x37,
        0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0x60, 0x37, 0xc1, 0x8c, 0x00, 0x00, 0x00,
        0x06, 0x41, 0x9b, 0x80, 0x37, 0xc1, 0x8c, 0x00, 0x00, 0x00, 0x06, 0x41, 0x9b, 0xa0, 0x2f,
        0xc1, 0x8c,
    ];

    fn wait_for_ready_and_frame(player: &VideoPlayer) -> crate::codec::DecodedFrame {
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut latest_frame = None;
        while Instant::now() < deadline {
            if let Some(frame) = player.take_latest_frame() {
                latest_frame = Some(frame);
            }
            let snap = player.snapshot();
            assert!(
                snap.state != VideoLoadState::Error,
                "video engine failed: {:?}",
                snap.error
            );
            if snap.state == VideoLoadState::Ready
                && let Some(frame) = latest_frame.as_ref()
            {
                return (**frame).clone();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "timed out waiting for video frame; snapshot={:?}",
            player.snapshot()
        );
    }

    #[test]
    fn mp4_file_playback_decodes_frames_seeks_and_releases_file_handle() {
        let unique = format!(
            "quicklime_mp4_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let mp4_path = dir.join("clip.mp4");
        std::fs::write(&mp4_path, TINY_TEST_MP4).expect("write mp4");

        let notify_pair = Arc::new((Mutex::new(0usize), Condvar::new()));
        let notify_ref = Arc::clone(&notify_pair);
        let mut player = VideoPlayer::open(
            VideoInput::FilePath(mp4_path.clone()),
            VideoOpenOptions {
                autoplay: true,
                looping: true,
                muted: true,
                volume: 0.5,
            },
            Arc::new(move || {
                let (lock, cv) = &*notify_ref;
                if let Ok(mut c) = lock.lock() {
                    *c += 1;
                    cv.notify_all();
                }
            }),
        );

        let frame = wait_for_ready_and_frame(&player);
        assert_eq!((frame.width, frame.height), (128, 96));
        assert_eq!(frame.rgba.len(), 128 * 96 * 4);
        let center_idx = (48 * 128 + 64) * 4;
        assert_eq!(frame.rgba[center_idx + 3], 255);
        assert!(
            frame.rgba[center_idx + 1] > frame.rgba[center_idx] + 40
                && frame.rgba[center_idx + 1] > frame.rgba[center_idx + 2] + 40,
            "expected green-dominant center pixel, got {:?}",
            &frame.rgba[center_idx..center_idx + 4]
        );

        let snap = player.snapshot();
        assert!(
            snap.duration > 0.1,
            "expected positive duration, got {}",
            snap.duration
        );
        assert!(snap.muted);

        player.pause();
        player.seek(0.25);
        player.set_muted(false);
        player.set_volume(0.8);
        player.set_looping(false);

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let s = player.snapshot();
            if !s.playing
                && !s.muted
                && (s.volume - 0.8).abs() < 0.05
                && !s.looping
                && (s.current_time - 0.25).abs() < 0.2
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = player.snapshot();
        assert!(!s.playing);
        assert!(!s.muted);
        assert!(!s.looping);
        assert!(
            (s.volume - 0.8).abs() < 0.05,
            "expected volume near 0.8, got {}",
            s.volume
        );
        assert!(
            (s.current_time - 0.25).abs() < 0.2,
            "expected seek target near 0.25s, got {}",
            s.current_time
        );

        player.shutdown_blocking();
        std::fs::remove_file(&mp4_path)
            .expect("file handle must be released after shutdown_blocking");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mp4_archive_stream_playback_decodes_frames() {
        struct MemMp4Source;
        impl ImageSource for MemMp4Source {
            fn source_label(&self) -> &str {
                "mem-mp4"
            }
            fn len(&self) -> usize {
                1
            }
            fn entry_meta(&self, index: usize) -> Option<EntryMeta> {
                (index == 0).then(|| EntryMeta {
                    display_name: "clip.mp4".to_owned(),
                    full_label: "clip.mp4".to_owned(),
                    byte_size: Some(TINY_TEST_MP4.len() as u64),
                    extension: Some("mp4".to_owned()),
                })
            }
            fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
                if index == 0 {
                    Ok(TINY_TEST_MP4.to_vec())
                } else {
                    Err(SourceError::NotFound("missing".to_owned()))
                }
            }
            fn entry_path(&self, _index: usize) -> Option<PathBuf> {
                None
            }
            fn entry_id(&self, index: usize) -> Option<EntryId> {
                (index == 0).then_some(EntryId::ArchiveMember(0))
            }
        }

        let source: Arc<dyn ImageSource> = Arc::new(MemMp4Source);
        let mut player = VideoPlayer::open(
            VideoInput::ArchiveEntry {
                source,
                index: 0,
                extension: "mp4".to_owned(),
            },
            VideoOpenOptions::default(),
            Arc::new(|| {}),
        );

        let frame = wait_for_ready_and_frame(&player);
        assert_eq!((frame.width, frame.height), (128, 96));
        let center_idx = (48 * 128 + 64) * 4;
        assert_eq!(frame.rgba[center_idx + 3], 255);
        assert!(
            frame.rgba[center_idx + 1] > frame.rgba[center_idx] + 40
                && frame.rgba[center_idx + 1] > frame.rgba[center_idx + 2] + 40,
            "expected green-dominant center pixel, got {:?}",
            &frame.rgba[center_idx..center_idx + 4]
        );
        player.shutdown_blocking();
    }
}
