use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use crate::codec::{self, DecodedImage, OutputColorProfile};
use crate::source::{
    EntryId, EntryRevision, ImageSource, SourceError, is_supported_video_extension,
};

/// Default RAM budget for cached decoded images (512 MiB).
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 512 * 1024 * 1024;

/// Monotonic identifier distinguishing separate opened `ImageSource` instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceId(pub u64);

/// Cache key identifying a specific entry and content revision within an `ImageSource`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub source_id: SourceId,
    pub entry_id: EntryId,
    pub revision: EntryRevision,
}

/// Builds a revision-aware cache key for entry `index` inside `source`.
pub fn cache_key_for(
    source: &dyn ImageSource,
    source_id: SourceId,
    index: usize,
) -> Option<CacheKey> {
    let entry_id = source.entry_id(index)?;
    let revision = source.entry_revision(index);
    Some(CacheKey {
        source_id,
        entry_id,
        revision,
    })
}

/// Error produced when loading or decoding an image entry fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    Source(SourceError),
    Codec(String),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(err) => err.fmt(f),
            Self::Codec(msg) => f.write_str(msg),
        }
    }
}

/// Completed decode job returned from the worker pool.
pub struct DecodeResult {
    pub key: CacheKey,
    pub cancelled: bool,
    pub result: Result<Arc<DecodedImage>, DecodeError>,
}

struct CachedEntry {
    image: Arc<DecodedImage>,
    bytes: usize,
    last_used: u64,
}

struct DecodeJob {
    key: CacheKey,
    index: usize,
    generation: u64,
    is_prefetch: bool,
    source: Arc<dyn ImageSource>,
    color_target: OutputColorProfile,
}

struct QueueState {
    jobs: VecDeque<DecodeJob>,
    active_key: Option<CacheKey>,
    active_prefetch_workers: usize,
    worker_count: usize,
    shutdown: bool,
}

struct SharedState {
    queue: Mutex<QueueState>,
    cv: Condvar,
    current_generation: AtomicU64,
    results: Mutex<Vec<DecodeResult>>,
}

/// Bounded-memory LRU decoded image cache backed by a priority background decode pool.
pub struct ImageCache {
    entries: HashMap<CacheKey, CachedEntry>,
    in_flight: HashSet<CacheKey>,
    total_bytes: usize,
    max_bytes: usize,
    access_tick: u64,
    latest_key: Option<CacheKey>,
    color_target: OutputColorProfile,
    shared: Arc<SharedState>,
    notify: Arc<dyn Fn() + Send + Sync>,
    target_workers: usize,
    workers: Vec<JoinHandle<()>>,
}

impl ImageCache {
    /// Creates an image cache with `max_bytes` RAM budget and spawns background decode workers.
    pub fn new(max_bytes: usize, on_ready: impl Fn() + Send + Sync + 'static) -> Self {
        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2);
        Self::with_workers(max_bytes, worker_count, on_ready)
    }

    fn with_workers(
        max_bytes: usize,
        worker_count: usize,
        on_ready: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(SharedState {
            queue: Mutex::new(QueueState {
                jobs: VecDeque::new(),
                active_key: None,
                active_prefetch_workers: 0,
                worker_count: worker_count.max(1),
                shutdown: false,
            }),
            cv: Condvar::new(),
            current_generation: AtomicU64::new(0),
            results: Mutex::new(Vec::new()),
        });

        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(on_ready);

        Self {
            entries: HashMap::new(),
            in_flight: HashSet::new(),
            total_bytes: 0,
            max_bytes,
            access_tick: 0,
            latest_key: None,
            color_target: OutputColorProfile::srgb(),
            shared,
            notify,
            target_workers: worker_count,
            workers: Vec::new(),
        }
    }

    fn ensure_workers_started(&mut self) {
        if !self.workers.is_empty() || self.target_workers == 0 {
            return;
        }
        self.workers.reserve(self.target_workers);
        for worker_idx in 0..self.target_workers {
            let shared_ref = Arc::clone(&self.shared);
            let notify_ref = Arc::clone(&self.notify);
            let handle = std::thread::Builder::new()
                .name(format!("quicklime-decode-{worker_idx}"))
                .spawn(move || worker_loop(shared_ref, notify_ref))
                .expect("failed to spawn image decode worker");
            self.workers.push(handle);
        }
    }

    /// Updates the target display color profile, invalidating cached images decoded for another profile.
    pub fn set_color_target(&mut self, target: OutputColorProfile) -> bool {
        if self.color_target == target {
            return false;
        }
        self.color_target = target;
        self.entries.clear();
        self.total_bytes = 0;
        self.cancel_pending();
        true
    }

    /// Returns a cached decoded image if present and updates its LRU recency.
    pub fn get(&mut self, key: &CacheKey) -> Option<Arc<DecodedImage>> {
        let tick = self.next_tick();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_used = tick;
            self.latest_key = Some(key.clone());
            return Some(Arc::clone(&entry.image));
        }
        None
    }

    /// Prioritizes decoding `active_index` and queues neighboring prefetch entries (`+1, +2, -1`).
    pub fn request_and_prefetch(
        &mut self,
        source: &Arc<dyn ImageSource>,
        source_id: SourceId,
        active_index: usize,
    ) {
        self.request_inner(source, source_id, active_index, true);
    }

    /// Queues neighboring prefetch entries (`+1, +2, -1`) without decoding `active_index`
    /// (used when a startup fast-decode worker is already decoding `active_index`).
    pub fn prefetch_neighbors_only(
        &mut self,
        source: &Arc<dyn ImageSource>,
        source_id: SourceId,
        active_index: usize,
    ) {
        self.request_inner(source, source_id, active_index, false);
    }

    fn request_inner(
        &mut self,
        source: &Arc<dyn ImageSource>,
        source_id: SourceId,
        active_index: usize,
        include_active: bool,
    ) {
        let len = source.len();
        if len == 0 || active_index >= len {
            return;
        }

        let Some(active_key) = cache_key_for(source.as_ref(), source_id, active_index) else {
            return;
        };
        self.latest_key = Some(active_key.clone());

        let generation = self
            .shared
            .current_generation
            .fetch_add(1, Ordering::SeqCst)
            + 1;
        let mut queue = self
            .shared
            .queue
            .lock()
            .expect("decode queue lock poisoned");
        queue.active_key = Some(active_key.clone());

        // Promote a queued prefetch job if its entry just became active, and drop obsolete jobs.
        let mut promoted: Option<DecodeJob> = None;
        let old_jobs = std::mem::take(&mut queue.jobs);
        for mut job in old_jobs {
            if include_active && job.key == active_key && promoted.is_none() {
                job.source = Arc::clone(source);
                job.index = active_index;
                job.is_prefetch = false;
                job.generation = generation;
                promoted = Some(job);
            } else if job.generation != generation {
                self.in_flight.remove(&job.key);
            } else {
                queue.jobs.push_back(job);
            }
        }

        let mut added = false;
        let active_is_video = is_video_entry(source.as_ref(), active_index);
        if include_active && !active_is_video {
            if let Some(job) = promoted {
                queue.jobs.push_front(job);
                added = true;
            } else if !self.entries.contains_key(&active_key)
                && self.in_flight.insert(active_key.clone())
            {
                queue.jobs.push_front(DecodeJob {
                    key: active_key,
                    index: active_index,
                    generation,
                    is_prefetch: false,
                    source: Arc::clone(source),
                    color_target: self.color_target.clone(),
                });
                added = true;
            }
        } else if let Some(job) = promoted {
            self.in_flight.remove(&job.key);
        }

        let sequential = source.is_sequential_archive();
        for offset in [1isize, 2, -1] {
            let Some(idx) = (if sequential {
                active_index.checked_add_signed(offset).filter(|&i| i < len)
            } else {
                wrapped_index(active_index, offset, len)
            }) else {
                continue;
            };
            if is_video_entry(source.as_ref(), idx) {
                continue;
            }
            let Some(key) = cache_key_for(source.as_ref(), source_id, idx) else {
                continue;
            };
            if !self.entries.contains_key(&key) && self.in_flight.insert(key.clone()) {
                queue.jobs.push_back(DecodeJob {
                    key,
                    index: idx,
                    generation,
                    is_prefetch: true,
                    source: Arc::clone(source),
                    color_target: self.color_target.clone(),
                });
                added = true;
            }
        }

        drop(queue);
        if added {
            self.ensure_workers_started();
            self.shared.cv.notify_all();
        }
    }

    /// Drains completed background decodes, updates the LRU cache, and returns the results.
    pub fn poll_results(&mut self) -> Vec<DecodeResult> {
        let mut drained = {
            let mut results = self
                .shared
                .results
                .lock()
                .expect("decode results lock poisoned");
            std::mem::take(&mut *results)
        };

        for res in &mut drained {
            self.in_flight.remove(&res.key);
            if !res.cancelled
                && let Ok(img) = &res.result
            {
                if img.color_target == self.color_target {
                    self.insert(res.key.clone(), Arc::clone(img));
                } else {
                    res.cancelled = true;
                }
            }
        }

        drained
    }

    /// Inserts a decoded image into the cache, evicting older entries above `max_bytes`.
    pub fn insert(&mut self, key: CacheKey, image: Arc<DecodedImage>) {
        let bytes = image.approx_byte_size().max(1);
        let tick = self.next_tick();

        if let Some(prev) = self.entries.insert(
            key.clone(),
            CachedEntry {
                image,
                bytes,
                last_used: tick,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
        self.total_bytes += bytes;
        self.evict_if_needed(&key);
    }

    /// Evicts all cached revisions matching `(source_id, entry_id)` (e.g. after permanent deletion).
    pub fn remove_entry(&mut self, source_id: SourceId, entry_id: &EntryId) {
        let doomed: Vec<CacheKey> = self
            .entries
            .keys()
            .filter(|k| k.source_id == source_id && &k.entry_id == entry_id)
            .cloned()
            .collect();
        for key in doomed {
            if let Some(removed) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
            if self.latest_key.as_ref() == Some(&key) {
                self.latest_key = None;
            }
        }
    }

    /// Migrates a cached image entry to a new cache key (e.g. after an in-place rename).
    pub fn rename_entry(&mut self, old_key: &CacheKey, new_key: CacheKey) {
        if old_key == &new_key {
            return;
        }
        if let Some(entry) = self.entries.remove(old_key) {
            if self.latest_key.as_ref() == Some(old_key) {
                self.latest_key = Some(new_key.clone());
            }
            if let Some(replaced) = self.entries.insert(new_key, entry) {
                self.total_bytes = self.total_bytes.saturating_sub(replaced.bytes);
            }
        }
    }

    /// Cancels all queued background decode and prefetch jobs without evicting cached entries.
    pub fn cancel_pending(&mut self) {
        self.shared
            .current_generation
            .fetch_add(1, Ordering::SeqCst);
        let mut queue = self
            .shared
            .queue
            .lock()
            .expect("decode queue lock poisoned");
        queue.active_key = None;
        for job in queue.jobs.drain(..) {
            self.in_flight.remove(&job.key);
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.access_tick += 1;
        self.access_tick
    }

    fn evict_if_needed(&mut self, protect_key: &CacheKey) {
        while self.total_bytes > self.max_bytes && self.entries.len() > 1 {
            let victim = self
                .entries
                .iter()
                .filter(|&(k, _)| k != protect_key && self.latest_key.as_ref() != Some(k))
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone());

            let Some(victim_key) = victim else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
    }
}

impl Drop for ImageCache {
    fn drop(&mut self) {
        {
            let mut queue = self
                .shared
                .queue
                .lock()
                .expect("decode queue lock poisoned");
            queue.shutdown = true;
            queue.jobs.clear();
            self.shared.cv.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

struct PrefetchSlotGuard {
    shared: Option<Arc<SharedState>>,
}

impl Drop for PrefetchSlotGuard {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take()
            && let Ok(mut queue) = shared.queue.lock()
        {
            queue.active_prefetch_workers = queue.active_prefetch_workers.saturating_sub(1);
            shared.cv.notify_all();
        }
    }
}

fn take_next_job(queue: &mut QueueState) -> Option<(DecodeJob, bool)> {
    if let Some(fg_idx) = queue.jobs.iter().position(|j| !j.is_prefetch) {
        return queue.jobs.remove(fg_idx).map(|job| (job, false));
    }
    let can_run_prefetch =
        queue.worker_count <= 1 || queue.active_prefetch_workers < queue.worker_count - 1;
    if can_run_prefetch && let Some(job) = queue.jobs.pop_front() {
        queue.active_prefetch_workers += 1;
        return Some((job, true));
    }
    None
}

fn worker_loop(shared: Arc<SharedState>, notify: Arc<dyn Fn() + Send + Sync>) {
    loop {
        let (job, skip_as_stale, _prefetch_guard) = {
            let mut queue = shared.queue.lock().expect("decode queue lock poisoned");
            let picked = loop {
                if queue.shutdown {
                    return;
                }
                if let Some(pair) = take_next_job(&mut queue) {
                    break pair;
                }
                queue = shared
                    .cv
                    .wait(queue)
                    .expect("decode queue condvar wait poisoned");
            };
            let (job, held_prefetch_slot) = picked;
            let guard = PrefetchSlotGuard {
                shared: held_prefetch_slot.then(|| Arc::clone(&shared)),
            };
            let active_gen = shared.current_generation.load(Ordering::Acquire);
            let stale = job.is_prefetch
                && job.generation != active_gen
                && queue.active_key.as_ref() != Some(&job.key);
            (job, stale, guard)
        };

        if skip_as_stale {
            let mut results = shared.results.lock().expect("decode results lock poisoned");
            results.push(DecodeResult {
                key: job.key,
                cancelled: true,
                result: Err(DecodeError::Codec(String::new())),
            });
            drop(results);
            notify();
            continue;
        }

        let decoded = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            decode_from_source(&*job.source, job.index, &job.color_target)
        })) {
            Ok(res) => res.map(Arc::new),
            Err(_) => Err(DecodeError::Codec(
                "decoder panicked on malformed image data".to_owned(),
            )),
        };
        let post_stale = if job.is_prefetch {
            let queue = shared.queue.lock().expect("decode queue lock poisoned");
            let active_gen = shared.current_generation.load(Ordering::Acquire);
            job.generation != active_gen && queue.active_key.as_ref() != Some(&job.key)
        } else {
            false
        };
        {
            let mut results = shared.results.lock().expect("decode results lock poisoned");
            if post_stale {
                results.push(DecodeResult {
                    key: job.key,
                    cancelled: true,
                    result: Err(DecodeError::Codec(String::new())),
                });
            } else {
                results.push(DecodeResult {
                    key: job.key,
                    cancelled: false,
                    result: decoded,
                });
            }
        }
        notify();
    }
}

fn is_video_entry(source: &dyn ImageSource, index: usize) -> bool {
    source
        .entry_meta(index)
        .and_then(|meta| meta.extension)
        .as_deref()
        .is_some_and(is_supported_video_extension)
}

fn decode_from_source(
    source: &dyn ImageSource,
    index: usize,
    color_target: &OutputColorProfile,
) -> Result<DecodedImage, DecodeError> {
    let meta = source
        .entry_meta(index)
        .ok_or_else(|| DecodeError::Codec(format!("missing entry metadata at index {index}")))?;
    let bytes = source.read_bytes(index).map_err(DecodeError::Source)?;
    codec::decode_bytes_with_profile(&bytes, meta.extension.as_deref(), color_target)
        .map_err(DecodeError::Codec)
}

fn wrapped_index(current: usize, offset: isize, len: usize) -> Option<usize> {
    if len <= 1 {
        return None;
    }
    let idx = (current as isize + offset).rem_euclid(len as isize) as usize;
    if idx == current { None } else { Some(idx) }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex, mpsc};
    use std::time::Duration;

    use super::{CacheKey, ImageCache, SourceId};
    use crate::codec::ImageMetadata;
    use crate::codec::{DecodedFrame, DecodedImage, LoopCount, OutputColorProfile};
    use crate::source::{EntryId, EntryMeta, EntryRevision, ImageSource, SourceError};

    fn dummy_image(byte_len: usize) -> Arc<DecodedImage> {
        Arc::new(DecodedImage {
            frames: vec![Arc::new(DecodedFrame {
                width: 1,
                height: 1,
                rgba: vec![255; byte_len],
                delay: Duration::from_millis(100),
            })],
            overview: None,
            svg: None,
            format_name: "PNG",
            loop_count: LoopCount::Infinite,
            is_multi_page: false,
            truncated_frames: false,
            metadata: ImageMetadata::default(),
            color_target: OutputColorProfile::srgb(),
            stream: None,
        })
    }

    struct GatedSource {
        png_bytes: Vec<u8>,
        gate_index_zero: Arc<(Mutex<bool>, Condvar)>,
        index_zero_entered: Arc<AtomicBool>,
    }

    impl ImageSource for GatedSource {
        fn source_label(&self) -> &str {
            "gated"
        }

        fn len(&self) -> usize {
            4
        }

        fn entry_meta(&self, index: usize) -> Option<EntryMeta> {
            (index < 4).then(|| EntryMeta {
                display_name: format!("img_{index}.png"),
                full_label: format!("img_{index}.png"),
                byte_size: Some(self.png_bytes.len() as u64),
                extension: Some("png".to_owned()),
            })
        }

        fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
            if index == 0 {
                self.index_zero_entered.store(true, Ordering::SeqCst);
                let (lock, cv) = &*self.gate_index_zero;
                let mut released = lock.lock().expect("gate lock");
                while !*released {
                    released = cv.wait(released).expect("gate wait");
                }
            }
            Ok(self.png_bytes.clone())
        }

        fn entry_path(&self, _index: usize) -> Option<PathBuf> {
            None
        }

        fn entry_id(&self, index: usize) -> Option<EntryId> {
            (index < 4).then_some(EntryId::ArchiveMember(index))
        }
    }

    #[test]
    fn lru_eviction_respects_budget_and_keeps_recent() {
        let mut cache = ImageCache::with_workers(250, 1, || {});
        let k1 = CacheKey {
            source_id: SourceId(1),
            entry_id: EntryId::ArchiveMember(0),
            revision: EntryRevision::default(),
        };
        let k2 = CacheKey {
            source_id: SourceId(1),
            entry_id: EntryId::ArchiveMember(1),
            revision: EntryRevision::default(),
        };
        let k3 = CacheKey {
            source_id: SourceId(1),
            entry_id: EntryId::ArchiveMember(2),
            revision: EntryRevision::default(),
        };

        cache.insert(k1.clone(), dummy_image(100));
        cache.insert(k2.clone(), dummy_image(100));
        assert!(cache.get(&k1).is_some()); // Refresh k1 so k2 becomes the oldest.
        cache.insert(k3.clone(), dummy_image(100));

        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k3).is_some());
    }

    #[test]
    fn cache_key_survives_reorder_and_invalidates_on_revision_change() {
        let mut cache = ImageCache::with_workers(1024, 1, || {});
        let entry_id = EntryId::FilePath(PathBuf::from("c:/pics/hero.png"));
        let rev1 = EntryRevision {
            byte_size: 4096,
            modified: None,
        };
        let rev2 = EntryRevision {
            byte_size: 4100,
            modified: None,
        };
        let key_v1 = CacheKey {
            source_id: SourceId(1),
            entry_id: entry_id.clone(),
            revision: rev1,
        };
        let key_v2 = CacheKey {
            source_id: SourceId(1),
            entry_id,
            revision: rev2,
        };

        cache.insert(key_v1.clone(), dummy_image(64));
        assert!(cache.get(&key_v1).is_some());
        assert!(cache.get(&key_v2).is_none());
    }

    #[test]
    fn promoted_prefetch_reads_the_selected_file_after_a_reorder() {
        use crate::source::FolderSource;

        let dir = std::env::temp_dir().join(format!("quicklime_promote_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("b.png"), b"b").unwrap();
        std::fs::write(dir.join("c.png"), b"c").unwrap();
        let (folder, _) = FolderSource::open(&dir).unwrap();
        std::fs::write(dir.join("a.png"), b"a").unwrap();
        let updated: Arc<dyn ImageSource> = Arc::new(folder.rescan().unwrap());
        let original: Arc<dyn ImageSource> = Arc::new(folder);
        let mut cache = ImageCache::with_workers(1024, 0, || {});
        cache.request_and_prefetch(&original, SourceId(1), 0);
        cache.request_and_prefetch(&updated, SourceId(1), 2);
        let queue = cache.shared.queue.lock().unwrap();
        let job = queue.jobs.front().unwrap();
        assert_eq!(job.source.read_bytes(job.index).unwrap(), b"c");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn promoting_queued_prefetch_never_strands_in_flight() {
        let mut png_bytes = Vec::new();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode test png");

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new(AtomicBool::new(false));
        let source: Arc<dyn ImageSource> = Arc::new(GatedSource {
            png_bytes,
            gate_index_zero: Arc::clone(&gate),
            index_zero_entered: Arc::clone(&entered),
        });

        let (tx, rx) = mpsc::channel();
        // Single worker ensures index 0 blocks while prefetches sit queued, then index 1 is promoted.
        let mut cache = ImageCache::with_workers(1024 * 1024, 1, move || {
            let _ = tx.send(());
        });

        cache.request_and_prefetch(&source, SourceId(1), 0);
        while !entered.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }

        // Rapidly step to index 1 while worker is busy on 0, then step to index 2 and back to 1.
        cache.request_and_prefetch(&source, SourceId(1), 1);
        cache.request_and_prefetch(&source, SourceId(1), 2);
        cache.request_and_prefetch(&source, SourceId(1), 1);

        {
            let (lock, cv) = &*gate;
            *lock.lock().expect("gate lock") = true;
            cv.notify_all();
        }

        let key1 = CacheKey {
            source_id: SourceId(1),
            entry_id: EntryId::ArchiveMember(1),
            revision: EntryRevision::default(),
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while cache.get(&key1).is_none() {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "promoted entry 1 remained stranded");
            let _ = rx.recv_timeout(remaining);
            let _ = cache.poll_results();
        }
    }

    #[test]
    fn sequential_archive_does_not_wrap_prefetch_from_first_entry() {
        let mut png_bytes = Vec::new();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode test png");

        struct SequentialSource(Vec<u8>, Arc<Mutex<Vec<usize>>>);
        impl ImageSource for SequentialSource {
            fn source_label(&self) -> &str {
                "seq"
            }
            fn len(&self) -> usize {
                5
            }
            fn entry_meta(&self, index: usize) -> Option<EntryMeta> {
                (index < 5).then(|| EntryMeta {
                    display_name: format!("{index}.png"),
                    full_label: format!("{index}.png"),
                    byte_size: Some(self.0.len() as u64),
                    extension: Some("png".to_owned()),
                })
            }
            fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
                self.1.lock().expect("reads lock").push(index);
                Ok(self.0.clone())
            }
            fn entry_path(&self, _index: usize) -> Option<PathBuf> {
                None
            }
            fn entry_id(&self, index: usize) -> Option<EntryId> {
                (index < 5).then_some(EntryId::ArchiveMember(index))
            }
            fn is_sequential_archive(&self) -> bool {
                true
            }
        }

        let reads = Arc::new(Mutex::new(Vec::new()));
        let source: Arc<dyn ImageSource> =
            Arc::new(SequentialSource(png_bytes, Arc::clone(&reads)));
        let (tx, rx) = mpsc::channel();
        let mut cache = ImageCache::with_workers(1024 * 1024, 1, move || {
            let _ = tx.send(());
        });

        cache.request_and_prefetch(&source, SourceId(1), 0);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let key2 = CacheKey {
            source_id: SourceId(1),
            entry_id: EntryId::ArchiveMember(2),
            revision: EntryRevision::default(),
        };
        while cache.get(&key2).is_none() {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for forward prefetch"
            );
            let _ = rx.recv_timeout(remaining);
            let _ = cache.poll_results();
        }

        let key4 = CacheKey {
            source_id: SourceId(1),
            entry_id: EntryId::ArchiveMember(4),
            revision: EntryRevision::default(),
        };
        assert!(
            cache.get(&key4).is_none(),
            "sequential archive wrapped around to last entry on index 0"
        );
        let recorded = reads.lock().expect("reads lock").clone();
        assert!(
            !recorded.contains(&4),
            "last entry was read during page 1 prefetch: {recorded:?}"
        );
    }

    #[test]
    fn worker_recovers_from_panicking_source_without_stranding_subsequent_jobs() {
        use std::sync::mpsc;

        use super::DecodeError;

        struct MixedSource {
            valid_png: Vec<u8>,
        }
        impl ImageSource for MixedSource {
            fn source_label(&self) -> &str {
                "mixed"
            }
            fn len(&self) -> usize {
                2
            }
            fn entry_meta(&self, index: usize) -> Option<crate::source::EntryMeta> {
                Some(crate::source::EntryMeta {
                    display_name: format!("{index}.png"),
                    full_label: format!("{index}.png"),
                    byte_size: Some(self.valid_png.len() as u64),
                    extension: Some("png".to_owned()),
                })
            }
            fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
                if index == 0 {
                    panic!("simulated decoder panic");
                }
                Ok(self.valid_png.clone())
            }
            fn entry_path(&self, _index: usize) -> Option<PathBuf> {
                None
            }
            fn entry_id(&self, index: usize) -> Option<EntryId> {
                (index < 2).then_some(EntryId::ArchiveMember(index))
            }
        }

        let mut png_bytes = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([20, 40, 60, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode png");

        let source: Arc<dyn ImageSource> = Arc::new(MixedSource {
            valid_png: png_bytes,
        });
        let (tx, rx) = mpsc::channel();
        let mut cache = ImageCache::with_workers(1024 * 1024, 1, move || {
            let _ = tx.send(());
        });

        // Index 0 panics inside the single worker thread.
        cache.request_and_prefetch(&source, SourceId(1), 0);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut panic_err = None;
        while panic_err.is_none() {
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!rem.is_zero(), "timed out waiting for panic decode result");
            let _ = rx.recv_timeout(rem);
            for res in cache.poll_results() {
                if res.key.entry_id == EntryId::ArchiveMember(0) && !res.cancelled {
                    panic_err = Some(res.result);
                }
            }
        }
        assert!(matches!(panic_err, Some(Err(DecodeError::Codec(_)))));

        // The single worker thread must remain alive and decode index 1 cleanly.
        let key1 = CacheKey {
            source_id: SourceId(1),
            entry_id: EntryId::ArchiveMember(1),
            revision: EntryRevision::default(),
        };
        cache.request_and_prefetch(&source, SourceId(1), 1);
        let deadline2 = std::time::Instant::now() + Duration::from_secs(3);
        while cache.get(&key1).is_none() {
            let rem = deadline2.saturating_duration_since(std::time::Instant::now());
            assert!(
                !rem.is_zero(),
                "worker thread died after panic; index 1 never completed"
            );
            let _ = rx.recv_timeout(rem);
            let _ = cache.poll_results();
        }
    }

    #[test]
    fn cache_skips_video_entries_while_prefetching_neighboring_images() {
        struct MixedMediaSource {
            png_bytes: Vec<u8>,
            reads: Arc<Mutex<Vec<usize>>>,
        }
        impl ImageSource for MixedMediaSource {
            fn source_label(&self) -> &str {
                "mixed-media"
            }
            fn len(&self) -> usize {
                3
            }
            fn entry_meta(&self, index: usize) -> Option<EntryMeta> {
                match index {
                    0 => Some(EntryMeta {
                        display_name: "0.mp4".to_owned(),
                        full_label: "0.mp4".to_owned(),
                        byte_size: Some(128),
                        extension: Some("mp4".to_owned()),
                    }),
                    1 => Some(EntryMeta {
                        display_name: "1.png".to_owned(),
                        full_label: "1.png".to_owned(),
                        byte_size: Some(self.png_bytes.len() as u64),
                        extension: Some("png".to_owned()),
                    }),
                    2 => Some(EntryMeta {
                        display_name: "2.mkv".to_owned(),
                        full_label: "2.mkv".to_owned(),
                        byte_size: Some(256),
                        extension: Some("mkv".to_owned()),
                    }),
                    _ => None,
                }
            }
            fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
                self.reads.lock().expect("reads lock").push(index);
                if index == 1 {
                    Ok(self.png_bytes.clone())
                } else {
                    panic!("video entry {index} must never be read by ImageCache");
                }
            }
            fn entry_path(&self, _index: usize) -> Option<PathBuf> {
                None
            }
            fn entry_id(&self, index: usize) -> Option<EntryId> {
                (index < 3).then_some(EntryId::ArchiveMember(index))
            }
        }

        let mut png_bytes = Vec::new();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode png");

        let reads = Arc::new(Mutex::new(Vec::new()));
        let source: Arc<dyn ImageSource> = Arc::new(MixedMediaSource {
            png_bytes,
            reads: Arc::clone(&reads),
        });
        let (tx, rx) = mpsc::channel();
        let mut cache = ImageCache::with_workers(1024 * 1024, 1, move || {
            let _ = tx.send(());
        });

        cache.request_and_prefetch(&source, SourceId(1), 0);
        let key1 = CacheKey {
            source_id: SourceId(1),
            entry_id: EntryId::ArchiveMember(1),
            revision: EntryRevision::default(),
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while cache.get(&key1).is_none() {
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!rem.is_zero(), "timed out waiting for neighbor image 1");
            let _ = rx.recv_timeout(rem);
            let _ = cache.poll_results();
        }

        assert_eq!(*reads.lock().expect("reads lock"), vec![1]);
    }
}
