use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use image::AnimationDecoder;
use jxl_oxide::image::ExtraChannelType;
use tiff::decoder::Decoder as TiffDecoder;

use super::color::{
    CompiledRgbaTransform, OutputColorProfile, SourceColorProfile, compile_rgba_transform,
};
use super::{
    DecodedFrame, check_frame_byte_limit, configure_jxl_color_management, decode_current_tiff_page,
    jxl_channels_to_rgba8,
};

/// Default RAM budget for the streaming animation sliding frame window (128 MiB).
pub const STREAM_WINDOW_BUDGET_BYTES: usize = 128 * 1024 * 1024;

/// Backing codec format for an animation streamed on demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamFormat {
    Gif,
    WebP,
    Apng,
    Jxl,
    Tiff,
    #[cfg(windows)]
    Wic,
}

/// Immutable specification needed to stream frames for a large multi-frame image.
#[derive(Debug, Clone)]
pub struct StreamingAnimationSpec {
    pub bytes: Arc<[u8]>,
    pub format: StreamFormat,
    pub total_frames: usize,
    pub is_multi_page: bool,
    pub max_frame_bytes: usize,
    pub color_source: Option<SourceColorProfile>,
    pub color_target: OutputColorProfile,
}

/// Counts image descriptor frames in a GIF byte stream without LZW decompression.
pub(crate) fn count_gif_frames(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 13 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return None;
    }

    let packed = bytes[10];
    let mut pos = 13usize;
    if packed & 0x80 != 0 {
        let gct_len = 3usize * (1usize << ((packed & 0x07) + 1));
        pos = pos.checked_add(gct_len)?;
        if pos > bytes.len() {
            return None;
        }
    }

    let mut count = 0usize;
    while pos < bytes.len() {
        let intro = bytes[pos];
        pos += 1;
        match intro {
            0x3B => break,
            0x21 => {
                // Skip extension label then sub-blocks.
                if pos >= bytes.len() {
                    return None;
                }
                pos += 1;
                pos = skip_gif_subblocks(bytes, pos)?;
            }
            0x2C => {
                if pos + 9 > bytes.len() {
                    return None;
                }
                let local_packed = bytes[pos + 8];
                pos += 9;
                if local_packed & 0x80 != 0 {
                    let lct_len = 3usize * (1usize << ((local_packed & 0x07) + 1));
                    pos = pos.checked_add(lct_len)?;
                    if pos > bytes.len() {
                        return None;
                    }
                }
                // Skip LZW minimum code size byte, then sub-blocks.
                if pos >= bytes.len() {
                    return None;
                }
                pos += 1;
                pos = skip_gif_subblocks(bytes, pos)?;
                count += 1;
            }
            _ => return if count > 0 { Some(count) } else { None },
        }
    }

    if count > 0 { Some(count) } else { None }
}

fn skip_gif_subblocks(bytes: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        let block_len = *bytes.get(pos)? as usize;
        pos += 1;
        if block_len == 0 {
            return Some(pos);
        }
        pos = pos.checked_add(block_len)?;
        if pos > bytes.len() {
            return None;
        }
    }
}

/// Counts `ANMF` animation frames in a RIFF/WebP container without decoding frame pixels.
pub(crate) fn count_webp_frames(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }

    let mut pos = 12usize;
    let mut count = 0usize;
    while pos + 8 <= bytes.len() {
        let fourcc = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        pos += 8;
        let padded = size.checked_add(size & 1)?;
        if pos.checked_add(padded)? > bytes.len() {
            break;
        }
        if fourcc == b"ANMF" {
            count += 1;
        }
        pos += padded;
    }

    if count > 0 { Some(count) } else { None }
}

/// Reads `num_frames` from an APNG `acTL` chunk without decompressing `IDAT`/`fdAT` payloads.
pub(crate) fn count_apng_frames(bytes: &[u8]) -> Option<usize> {
    const PNG_SIG: &[u8; 8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if !bytes.starts_with(PNG_SIG) {
        return None;
    }

    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let next = data_start.checked_add(len)?.checked_add(4)?;
        if next > bytes.len() {
            return None;
        }
        if kind == b"acTL" && len >= 4 {
            let frames = u32::from_be_bytes(bytes[data_start..data_start + 4].try_into().ok()?);
            return if frames > 0 {
                Some(frames as usize)
            } else {
                None
            };
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return None;
        }
        pos = next;
    }
    None
}

/// Counts pages in a TIFF container by traversing IFD headers without decoding pixel strips.
pub(crate) fn count_tiff_pages(bytes: &[u8]) -> Option<usize> {
    let mut decoder = TiffDecoder::new(Cursor::new(bytes)).ok()?;
    let mut count = 1usize;
    while decoder.more_images() {
        if decoder.next_image().is_err() {
            break;
        }
        count += 1;
    }
    Some(count)
}

struct StreamShared {
    frames: BTreeMap<usize, Arc<DecodedFrame>>,
    total_frames: usize,
    desired_frame: usize,
    playing: bool,
    shutdown: bool,
    seek_progress: Option<f32>,
    last_error: Option<String>,
}

/// Background streaming player keeping a bounded sliding RAM window around the playhead.
pub struct AnimationStreamPlayer {
    spec: StreamingAnimationSpec,
    shared: Arc<(Mutex<StreamShared>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl AnimationStreamPlayer {
    /// Starts a background stream worker seeded with `first_frame` (frame 0).
    pub fn new(
        spec: StreamingAnimationSpec,
        first_frame: Arc<DecodedFrame>,
        on_frame_ready: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self::with_window_budget(
            spec,
            first_frame,
            STREAM_WINDOW_BUDGET_BYTES,
            on_frame_ready,
        )
    }

    /// Starts a stream worker using an explicit sliding-window byte budget.
    pub fn with_window_budget(
        spec: StreamingAnimationSpec,
        first_frame: Arc<DecodedFrame>,
        window_budget_bytes: usize,
        on_frame_ready: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let frame_bytes = first_frame.rgba.len().max(1);
        let window_capacity = (window_budget_bytes / frame_bytes)
            .max(4)
            .min(spec.total_frames.max(4));

        let mut frames = BTreeMap::new();
        frames.insert(0, first_frame);

        let shared = Arc::new((
            Mutex::new(StreamShared {
                frames,
                total_frames: spec.total_frames.max(1),
                desired_frame: 0,
                playing: !spec.is_multi_page && spec.total_frames > 1,
                shutdown: false,
                seek_progress: None,
                last_error: None,
            }),
            Condvar::new(),
        ));

        let spec_worker = spec.clone();
        let shared_worker = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("quicklime-anim-stream".to_owned())
            .spawn(move || {
                stream_worker_loop(spec_worker, window_capacity, shared_worker, on_frame_ready);
            })
            .ok();

        Self {
            spec,
            shared,
            worker,
        }
    }

    /// Returns the total known frame count for the streaming animation.
    pub fn total_frames(&self) -> usize {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .total_frames
    }

    /// Returns a decoded frame if it is currently resident inside the RAM sliding window.
    pub fn get_frame(&self, index: usize) -> Option<Arc<DecodedFrame>> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .frames
            .get(&index)
            .cloned()
    }

    /// Updates the playhead target frame and playback state, waking the streamer worker.
    pub fn set_cursor(&self, frame_index: usize, playing: bool) {
        let mut guard = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let total = guard.total_frames.max(1);
        let clamped = frame_index % total;
        let seek_missing = !guard.frames.contains_key(&clamped);
        if seek_missing {
            guard.seek_progress = Some(0.0);
        } else {
            guard.seek_progress = None;
        }
        if guard.desired_frame != clamped || guard.playing != playing {
            guard.desired_frame = clamped;
            guard.playing = playing;
            self.shared.1.notify_one();
        }
    }

    /// Returns normalized `[0.0, 1.0]` background seek progress when awaiting an uncached frame.
    pub fn seek_progress(&self) -> Option<f32> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .seek_progress
    }

    /// Takes the most recent background stream decode error, if any.
    pub fn take_error(&self) -> Option<String> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_error
            .take()
    }

    /// Returns the immutable stream specification.
    #[allow(dead_code)]
    pub fn spec(&self) -> &StreamingAnimationSpec {
        &self.spec
    }
}

impl Drop for AnimationStreamPlayer {
    fn drop(&mut self) {
        {
            let mut guard = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            self.shared.1.notify_one();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn stream_worker_loop(
    spec: StreamingAnimationSpec,
    window_capacity: usize,
    shared: Arc<(Mutex<StreamShared>, Condvar)>,
    on_frame_ready: Arc<dyn Fn() + Send + Sync>,
) {
    let mut decoder = match FrameStreamDecoder::new(&spec) {
        Ok(dec) => dec,
        Err(err) => {
            let mut guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_error = Some(err);
            on_frame_ready();
            return;
        }
    };

    loop {
        let next_needed = {
            let mut guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if guard.shutdown {
                    return;
                }
                if let Some(target) =
                    pick_next_decode_target(&guard, window_capacity, decoder.is_random_access())
                {
                    break target;
                }
                guard = shared.1.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        };

        let target_result = decode_target_with_progress(
            &mut decoder,
            &spec,
            next_needed,
            window_capacity,
            &shared,
            &on_frame_ready,
        );

        match target_result {
            Ok(Some(reached_frame)) => {
                let notify = store_decoded_frame(
                    &shared,
                    next_needed,
                    reached_frame,
                    window_capacity,
                    decoder.is_random_access(),
                );
                if notify {
                    on_frame_ready();
                }
            }
            Ok(None) => {
                // Target became unnecessary because cursor moved or decoder hit EOF cleanly.
                let mut guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                if guard.frames.contains_key(&guard.desired_frame) {
                    guard.seek_progress = None;
                }
            }
            Err(err) => {
                let mut guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                guard.seek_progress = None;
                guard.last_error = Some(err);
                guard.playing = false;
                on_frame_ready();
                // Wait until cursor moves or shutdown so we don't spin on repeated failures.
                let cur_desired = guard.desired_frame;
                while !guard.shutdown && guard.desired_frame == cur_desired && !guard.playing {
                    guard = shared.1.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
}

fn window_bounds(cap: usize, playing: bool) -> (usize, usize) {
    let avail = cap.saturating_sub(1);
    let lookahead = if playing {
        ((cap * 3) / 5).max(1).min(avail)
    } else {
        (avail / 2).max(1).min(avail)
    };
    let lookbehind = avail.saturating_sub(lookahead);
    (lookahead, lookbehind)
}

fn pick_next_decode_target(
    shared: &StreamShared,
    window_capacity: usize,
    is_random_access: bool,
) -> Option<usize> {
    let total = shared.total_frames.max(1);
    let desired = shared.desired_frame % total;
    if !shared.frames.contains_key(&desired) {
        return Some(desired);
    }

    let (lookahead, lookbehind) = window_bounds(window_capacity, shared.playing);
    let lookahead = lookahead.min(total.saturating_sub(1));

    for offset in 1..=lookahead {
        let idx = (desired + offset) % total;
        if !shared.frames.contains_key(&idx) {
            return Some(idx);
        }
    }

    // Only random-access decoders prefetch behind a paused cursor so sequential streams don't
    // rewind to frame 0 unnecessarily; sequential playback and seek trails already populate RAM.
    if !shared.playing && is_random_access {
        let lookbehind = lookbehind.min(total.saturating_sub(1));
        for offset in 1..=lookbehind {
            let idx = (desired + total - (offset % total)) % total;
            if !shared.frames.contains_key(&idx) {
                return Some(idx);
            }
        }
    }

    None
}

fn decode_target_with_progress(
    decoder: &mut FrameStreamDecoder,
    spec: &StreamingAnimationSpec,
    target_idx: usize,
    window_capacity: usize,
    shared: &Arc<(Mutex<StreamShared>, Condvar)>,
    on_frame_ready: &Arc<dyn Fn() + Send + Sync>,
) -> Result<Option<Arc<DecodedFrame>>, String> {
    if decoder.is_random_access() {
        let frame = decoder.decode_random(target_idx, spec.max_frame_bytes)?;
        return Ok(Some(Arc::new(frame)));
    }

    if decoder.seq_next_idx() > target_idx {
        decoder.reset_sequential(spec)?;
    }

    let mut last_progress_notify = Instant::now();
    loop {
        let current_idx = decoder.seq_next_idx();
        let abort = {
            let guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown
        };
        if abort {
            return Ok(None);
        }

        match decoder.next_sequential(spec)? {
            Some(decoded) => {
                let frame = Arc::new(decoded);
                if current_idx == target_idx {
                    return Ok(Some(frame));
                }
                // Retain intermediate frames along the seek so backward stepping hits RAM.
                if store_decoded_frame(shared, current_idx, frame, window_capacity, false) {
                    on_frame_ready();
                    let latest_desired = shared
                        .0
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .desired_frame;
                    if latest_desired == current_idx {
                        return Ok(None);
                    }
                } else if target_idx > 0
                    && last_progress_notify.elapsed() >= Duration::from_millis(33)
                {
                    let updated = {
                        let mut guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.desired_frame == target_idx
                            && !guard.frames.contains_key(&target_idx)
                        {
                            guard.seek_progress =
                                Some((current_idx as f32 / target_idx as f32).clamp(0.0, 1.0));
                            true
                        } else {
                            false
                        }
                    };
                    if updated {
                        last_progress_notify = Instant::now();
                        on_frame_ready();
                    }
                }
            }
            None => {
                // Reached actual end of sequential stream: clamp total_frames cleanly if header overreported.
                let real_total = current_idx.max(1);
                {
                    let mut guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.total_frames != real_total {
                        guard.total_frames = real_total;
                        guard.desired_frame %= real_total;
                        on_frame_ready();
                    }
                }
                decoder.reset_sequential(spec)?;
                if target_idx >= real_total {
                    return Ok(None);
                }
            }
        }
    }
}

fn store_decoded_frame(
    shared: &Arc<(Mutex<StreamShared>, Condvar)>,
    idx: usize,
    frame: Arc<DecodedFrame>,
    window_capacity: usize,
    _random_access: bool,
) -> bool {
    let mut guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    let desired = guard.desired_frame;
    let total = guard.total_frames.max(1);
    let playing = guard.playing;

    if !guard.frames.contains_key(&idx) && guard.frames.len() >= window_capacity {
        let evict_key = guard
            .frames
            .keys()
            .copied()
            .filter(|&k| k != desired && k != idx)
            .max_by_key(|&k| eviction_score(k, desired, total, playing, window_capacity));
        if let Some(evict) = evict_key {
            let new_score = eviction_score(idx, desired, total, playing, window_capacity);
            let old_score = eviction_score(evict, desired, total, playing, window_capacity);
            // Keep existing higher-priority frames rather than thrashing lookahead on tiny windows.
            if old_score < new_score && idx != desired {
                return false;
            }
            guard.frames.remove(&evict);
        }
    }

    guard.frames.insert(idx, frame);
    if idx == desired {
        guard.seek_progress = None;
        true
    } else {
        false
    }
}

fn eviction_score(idx: usize, desired: usize, total: usize, playing: bool, cap: usize) -> usize {
    let fwd = (idx + total - (desired % total)) % total;
    let bwd = ((desired % total) + total - idx) % total;
    let (lookahead, lookbehind) = window_bounds(cap, playing);

    if playing {
        if fwd <= lookahead {
            fwd
        } else if bwd <= lookbehind {
            lookahead + bwd
        } else {
            1_000_000 + fwd.min(bwd)
        }
    } else if bwd <= lookbehind {
        bwd * 2
    } else if fwd <= lookahead {
        fwd * 2 + 1
    } else {
        1_000_000 + fwd.min(bwd)
    }
}

enum DecoderInner {
    Seq {
        frames: image::Frames<'static>,
        next_idx: usize,
        color_transform: CompiledRgbaTransform,
    },
    Jxl {
        image: Box<jxl_oxide::JxlImage>,
        post_transform: CompiledRgbaTransform,
    },
    Tiff {
        decoder: Box<TiffDecoder<Cursor<Arc<[u8]>>>>,
        color_target: OutputColorProfile,
    },
    #[cfg(windows)]
    Wic(super::wic::WicStreamDecoder),
}

struct FrameStreamDecoder {
    inner: DecoderInner,
}

impl FrameStreamDecoder {
    fn new(spec: &StreamingAnimationSpec) -> Result<Self, String> {
        let inner = build_decoder_inner(spec)?;
        Ok(Self { inner })
    }

    fn is_random_access(&self) -> bool {
        !matches!(self.inner, DecoderInner::Seq { .. })
    }

    fn seq_next_idx(&self) -> usize {
        match &self.inner {
            DecoderInner::Seq { next_idx, .. } => *next_idx,
            _ => 0,
        }
    }

    fn reset_sequential(&mut self, spec: &StreamingAnimationSpec) -> Result<(), String> {
        self.inner = build_decoder_inner(spec)?;
        Ok(())
    }

    fn next_sequential(
        &mut self,
        spec: &StreamingAnimationSpec,
    ) -> Result<Option<DecodedFrame>, String> {
        let DecoderInner::Seq {
            frames,
            next_idx,
            color_transform,
        } = &mut self.inner
        else {
            return Ok(None);
        };
        let Some(res) = frames.next() else {
            return Ok(None);
        };
        let frame =
            res.map_err(|err| format!("animation frame {} decode failed: {err}", *next_idx))?;
        let (num, den) = frame.delay().numer_denom_ms();
        let raw_ms = if den == 0 {
            100
        } else {
            u64::from(num) / u64::from(den)
        };
        let ms = if !spec.is_multi_page && raw_ms < 10 {
            100
        } else {
            raw_ms
        };
        let buf = frame.into_buffer();
        let (width, height) = buf.dimensions();
        let mut rgba = buf.into_raw();
        check_frame_byte_limit(width, height, spec.max_frame_bytes)?;
        color_transform.apply_in_place(&mut rgba);
        *next_idx += 1;
        Ok(Some(DecodedFrame {
            width,
            height,
            rgba,
            delay: Duration::from_millis(ms),
        }))
    }

    fn decode_random(
        &mut self,
        index: usize,
        max_frame_bytes: usize,
    ) -> Result<DecodedFrame, String> {
        match &mut self.inner {
            DecoderInner::Jxl {
                image,
                post_transform,
            } => {
                let (tps_num, tps_den, ec_alpha, ec_count) =
                    {
                        let header = image.image_header();
                        let (tps_num, tps_den) = match &header.metadata.animation {
                            Some(anim) => (anim.tps_numerator.max(1), anim.tps_denominator.max(1)),
                            None => (1000, 1),
                        };
                        let ec_alpha: Option<(usize, bool)> =
                            header.metadata.ec_info.iter().enumerate().find_map(
                                |(idx, ec)| match ec.ty {
                                    ExtraChannelType::Alpha { alpha_associated } => {
                                        Some((idx, alpha_associated))
                                    }
                                    _ => None,
                                },
                            );
                        let ec_count = header.metadata.ec_info.len();
                        (tps_num, tps_den, ec_alpha, ec_count)
                    };
                let render = image
                    .render_frame(index)
                    .map_err(|err| format!("JXL frame {index} render failed: {err}"))?;
                let fb = render.image_all_channels();
                let width = fb.width() as u32;
                let height = fb.height() as u32;
                check_frame_byte_limit(width, height, max_frame_bytes)?;
                let channels = fb.channels();
                let color_channels = channels.saturating_sub(ec_count);
                let alpha_channel =
                    ec_alpha.map(|(ec_idx, assoc)| (color_channels + ec_idx, assoc));
                let mut rgba = jxl_channels_to_rgba8(
                    fb.buf(),
                    width,
                    height,
                    channels,
                    color_channels,
                    alpha_channel,
                );
                post_transform.apply_in_place(&mut rgba);
                let ticks = render.duration();
                let raw_ms = (f64::from(ticks) * f64::from(tps_den) / f64::from(tps_num) * 1000.0)
                    .round() as u64;
                Ok(DecodedFrame {
                    width,
                    height,
                    rgba,
                    delay: Duration::from_millis(raw_ms.max(16)),
                })
            }
            DecoderInner::Tiff {
                decoder,
                color_target,
            } => {
                decoder
                    .seek_to_image(index)
                    .map_err(|err| format!("TIFF page {index} seek failed: {err}"))?;
                decode_current_tiff_page(decoder, max_frame_bytes, color_target)
            }
            #[cfg(windows)]
            DecoderInner::Wic(wic_dec) => wic_dec.decode_frame(index, max_frame_bytes),
            DecoderInner::Seq { .. } => unreachable!("sequential decoder handled separately"),
        }
    }
}

fn build_decoder_inner(spec: &StreamingAnimationSpec) -> Result<DecoderInner, String> {
    match spec.format {
        StreamFormat::Gif => {
            let dec = image::codecs::gif::GifDecoder::new(Cursor::new(Arc::clone(&spec.bytes)))
                .map_err(|err| format!("GIF stream init failed: {err}"))?;
            let color_transform =
                compile_rgba_transform(spec.color_source.as_ref(), &spec.color_target);
            Ok(DecoderInner::Seq {
                frames: dec.into_frames(),
                next_idx: 0,
                color_transform,
            })
        }
        StreamFormat::WebP => {
            let dec = image::codecs::webp::WebPDecoder::new(Cursor::new(Arc::clone(&spec.bytes)))
                .map_err(|err| format!("WebP stream init failed: {err}"))?;
            let color_transform =
                compile_rgba_transform(spec.color_source.as_ref(), &spec.color_target);
            Ok(DecoderInner::Seq {
                frames: dec.into_frames(),
                next_idx: 0,
                color_transform,
            })
        }
        StreamFormat::Apng => {
            let dec = image::codecs::png::PngDecoder::new(Cursor::new(Arc::clone(&spec.bytes)))
                .map_err(|err| format!("PNG stream init failed: {err}"))?;
            let apng = dec
                .apng()
                .map_err(|err| format!("APNG stream init failed: {err}"))?;
            let color_transform =
                compile_rgba_transform(spec.color_source.as_ref(), &spec.color_target);
            Ok(DecoderInner::Seq {
                frames: apng.into_frames(),
                next_idx: 0,
                color_transform,
            })
        }
        StreamFormat::Jxl => {
            let mut image = jxl_oxide::JxlImage::builder()
                .read(Cursor::new(Arc::clone(&spec.bytes)))
                .map_err(|err| format!("JXL stream init failed: {err}"))?;
            let handled = configure_jxl_color_management(&mut image, &spec.color_target);
            let post_transform = if handled {
                CompiledRgbaTransform::Identity
            } else {
                compile_rgba_transform(None, &spec.color_target)
            };
            Ok(DecoderInner::Jxl {
                image: Box::new(image),
                post_transform,
            })
        }
        StreamFormat::Tiff => {
            let dec = TiffDecoder::new(Cursor::new(Arc::clone(&spec.bytes)))
                .map_err(|err| format!("TIFF stream init failed: {err}"))?;
            Ok(DecoderInner::Tiff {
                decoder: Box::new(dec),
                color_target: spec.color_target.clone(),
            })
        }
        #[cfg(windows)]
        StreamFormat::Wic => {
            let dec = super::wic::WicStreamDecoder::new(&spec.bytes, spec.color_target.clone())?;
            Ok(DecoderInner::Wic(dec))
        }
    }
}
