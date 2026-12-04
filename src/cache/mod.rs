use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use crate::codec::{self, DecodedImage};
use crate::source::ImageSource;

/// Default RAM budget for cached decoded images (512 MiB).
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 512 * 1024 * 1024;

/// Monotonic identifier distinguishing separate opened `ImageSource` instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceId(pub u64);

/// Cache key identifying a specific entry within an `ImageSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub source_id: SourceId,
    pub index: usize,
}

/// Completed decode job returned from the worker pool.
pub struct DecodeResult {
    pub key: CacheKey,
    pub cancelled: bool,
    pub result: Result<Arc<DecodedImage>, String>,
}

struct CachedEntry {
    image: Arc<DecodedImage>,
    bytes: usize,
    last_used: u64,
}

struct DecodeJob {
    key: CacheKey,
    generation: u64,
    is_prefetch: bool,
    source: Arc<dyn ImageSource>,
}

struct QueueState {
    jobs: VecDeque<DecodeJob>,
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
    shared: Arc<SharedState>,
    workers: Vec<JoinHandle<()>>,
}

impl ImageCache {
    /// Creates an image cache with `max_bytes` RAM budget and spawns background decode workers.
    pub fn new(max_bytes: usize, on_ready: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(SharedState {
            queue: Mutex::new(QueueState {
                jobs: VecDeque::new(),
                shutdown: false,
            }),
            cv: Condvar::new(),
            current_generation: AtomicU64::new(0),
            results: Mutex::new(Vec::new()),
        });

        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(on_ready);
        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2);

        let mut workers = Vec::with_capacity(worker_count);
        for worker_idx in 0..worker_count {
            let shared_ref = Arc::clone(&shared);
            let notify_ref = Arc::clone(&notify);
            let handle = std::thread::Builder::new()
                .name(format!("quicklime-decode-{worker_idx}"))
                .spawn(move || worker_loop(shared_ref, notify_ref))
                .expect("failed to spawn image decode worker");
            workers.push(handle);
        }

        Self {
            entries: HashMap::new(),
            in_flight: HashSet::new(),
            total_bytes: 0,
            max_bytes,
            access_tick: 0,
            latest_key: None,
            shared,
            workers,
        }
    }

    /// Returns a cached decoded image if present and updates its LRU recency.
    pub fn get(&mut self, key: CacheKey) -> Option<Arc<DecodedImage>> {
        let tick = self.next_tick();
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = tick;
            self.latest_key = Some(key);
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
        let len = source.len();
        if len == 0 || active_index >= len {
            return;
        }

        let generation = self
            .shared
            .current_generation
            .fetch_add(1, Ordering::SeqCst)
            + 1;
        let active_key = CacheKey {
            source_id,
            index: active_index,
        };
        self.latest_key = Some(active_key);

        let mut new_jobs = Vec::new();
        if !self.entries.contains_key(&active_key) && self.in_flight.insert(active_key) {
            new_jobs.push((
                true,
                DecodeJob {
                    key: active_key,
                    generation,
                    is_prefetch: false,
                    source: Arc::clone(source),
                },
            ));
        }

        let prefetch_offsets: [isize; 3] = [1, 2, -1];
        for offset in prefetch_offsets {
            let Some(idx) = wrapped_index(active_index, offset, len) else {
                continue;
            };
            let key = CacheKey {
                source_id,
                index: idx,
            };
            if !self.entries.contains_key(&key) && self.in_flight.insert(key) {
                new_jobs.push((
                    false,
                    DecodeJob {
                        key,
                        generation,
                        is_prefetch: true,
                        source: Arc::clone(source),
                    },
                ));
            }
        }

        if new_jobs.is_empty() {
            return;
        }

        let mut queue = self
            .shared
            .queue
            .lock()
            .expect("decode queue lock poisoned");
        // Drop queued stale prefetch jobs immediately so rapid scrolling stays responsive.
        queue
            .jobs
            .retain(|job| !job.is_prefetch || job.generation == generation);
        for (priority, job) in new_jobs {
            if priority {
                queue.jobs.push_front(job);
            } else {
                queue.jobs.push_back(job);
            }
        }
        self.shared.cv.notify_all();
    }

    /// Drains completed background decodes, updates the LRU cache, and returns the results.
    pub fn poll_results(&mut self) -> Vec<DecodeResult> {
        let drained = {
            let mut results = self
                .shared
                .results
                .lock()
                .expect("decode results lock poisoned");
            std::mem::take(&mut *results)
        };

        for res in &drained {
            self.in_flight.remove(&res.key);
            if !res.cancelled
                && let Ok(img) = &res.result
            {
                self.insert(res.key, Arc::clone(img));
            }
        }

        drained
    }

    /// Inserts a decoded image into the cache, evicting older entries above `max_bytes`.
    pub fn insert(&mut self, key: CacheKey, image: Arc<DecodedImage>) {
        let bytes = image.approx_byte_size().max(1);
        let tick = self.next_tick();

        if let Some(prev) = self.entries.insert(
            key,
            CachedEntry {
                image,
                bytes,
                last_used: tick,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
        self.total_bytes += bytes;
        self.evict_if_needed(key);
    }

    fn next_tick(&mut self) -> u64 {
        self.access_tick += 1;
        self.access_tick
    }

    fn evict_if_needed(&mut self, protect_key: CacheKey) {
        while self.total_bytes > self.max_bytes && self.entries.len() > 1 {
            let victim = self
                .entries
                .iter()
                .filter(|&(&k, _)| k != protect_key && Some(k) != self.latest_key)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(&k, _)| k);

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

fn worker_loop(shared: Arc<SharedState>, notify: Arc<dyn Fn() + Send + Sync>) {
    loop {
        let job = {
            let mut queue = shared.queue.lock().expect("decode queue lock poisoned");
            while queue.jobs.is_empty() && !queue.shutdown {
                queue = shared
                    .cv
                    .wait(queue)
                    .expect("decode queue condvar wait poisoned");
            }
            if queue.shutdown {
                return;
            }
            queue.jobs.pop_front()
        };

        let Some(job) = job else {
            continue;
        };

        let active_gen = shared.current_generation.load(Ordering::Acquire);
        if job.is_prefetch && job.generation != active_gen {
            let mut results = shared.results.lock().expect("decode results lock poisoned");
            results.push(DecodeResult {
                key: job.key,
                cancelled: true,
                result: Err(String::new()),
            });
            continue;
        }

        let decoded = decode_from_source(&*job.source, job.key.index).map(Arc::new);
        {
            let mut results = shared.results.lock().expect("decode results lock poisoned");
            results.push(DecodeResult {
                key: job.key,
                cancelled: false,
                result: decoded,
            });
        }
        notify();
    }
}

fn decode_from_source(source: &dyn ImageSource, index: usize) -> Result<DecodedImage, String> {
    let meta = source
        .entry_meta(index)
        .ok_or_else(|| format!("missing entry metadata at index {index}"))?;
    let bytes = source.read_bytes(index)?;
    codec::decode_bytes(&bytes, meta.extension.as_deref())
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
    use std::sync::Arc;
    use std::time::Duration;

    use super::{CacheKey, ImageCache, SourceId};
    use crate::codec::{DecodedFrame, DecodedImage, LoopCount};

    fn dummy_image(byte_len: usize) -> Arc<DecodedImage> {
        Arc::new(DecodedImage {
            frames: vec![DecodedFrame {
                width: 1,
                height: 1,
                rgba: vec![255; byte_len],
                delay: Duration::from_millis(100),
            }],
            format_name: "PNG",
            loop_count: LoopCount::Infinite,
        })
    }

    #[test]
    fn lru_eviction_respects_budget_and_keeps_recent() {
        let mut cache = ImageCache::new(250, || {});
        let k1 = CacheKey {
            source_id: SourceId(1),
            index: 0,
        };
        let k2 = CacheKey {
            source_id: SourceId(1),
            index: 1,
        };
        let k3 = CacheKey {
            source_id: SourceId(1),
            index: 2,
        };

        cache.insert(k1, dummy_image(100));
        cache.insert(k2, dummy_image(100));
        assert!(cache.get(k1).is_some()); // Refresh k1 so k2 becomes the oldest.
        cache.insert(k3, dummy_image(100));

        assert!(cache.get(k1).is_some());
        assert!(cache.get(k2).is_none());
        assert!(cache.get(k3).is_some());
    }
}
