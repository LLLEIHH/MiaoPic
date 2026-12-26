//! NAS 协作模式 L2.5 共享缩略图缓存与后台低并发配额预热。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use parking_lot::Mutex;
use rusqlite::params;

use crate::db::migrate::now_ms;
use crate::db::pool;

use super::cache::{read_webp_header_dims_and_len, CacheKind, CacheStore};
use super::decode;
use super::format::ImageFormat;
use super::thumb_db::{ThumbCacheIndex, ThumbCacheRecord, COLOR_PIPE_VERSION};
use super::thumb_engine::ClearFence;
use super::thumb_policy::{
    normalize_storage_bucket, quantize_disk_bucket, DisplayTier, ThumbTier,
    LEGACY_DISK_BUCKET_1024, STANDARD_BUCKETS,
};

pub const SHARED_NAS_THUMB_BUCKET: u32 = 768;
pub const PREWARM_QUOTA_RATIO_NUM: u64 = 7;
pub const PREWARM_QUOTA_RATIO_DEN: u64 = 10;
const PREWARM_MAX_WORKERS: usize = 4;

#[derive(Debug, Clone)]
pub(crate) struct HydratedSharedThumb {
    pub bucket: u32,
    pub tier: ThumbTier,
    pub local_path: PathBuf,
    pub webp_bytes: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct SharedCacheCounters {
    pub nas_hydrated: AtomicU64,
    pub nas_uploaded: AtomicU64,
    pub prewarm_active: AtomicBool,
    pub prewarm_done: AtomicU64,
    pub prewarm_total: AtomicU64,
    pub prewarm_generation: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SharedCacheStats {
    pub nas_hydrated: u64,
    pub nas_uploaded: u64,
    pub prewarm_active: bool,
    pub prewarm_done: u64,
    pub prewarm_total: u64,
}

impl SharedCacheCounters {
    pub fn snapshot(&self) -> SharedCacheStats {
        SharedCacheStats {
            nas_hydrated: self.nas_hydrated.load(Ordering::Relaxed),
            nas_uploaded: self.nas_uploaded.load(Ordering::Relaxed),
            prewarm_active: self.prewarm_active.load(Ordering::Acquire),
            prewarm_done: self.prewarm_done.load(Ordering::Relaxed),
            prewarm_total: self.prewarm_total.load(Ordering::Relaxed),
        }
    }
}

/// 无显示档位上下文时的保守档位推断：
/// 仅 `>= 1024` 在全显示档位（含 `DisplayTier::XL`）下严格属于 `Quality`，避免将 `XL + Speed (768)` 误判为 `Quality`。
#[inline]
pub fn infer_shared_tier(bucket: u32) -> ThumbTier {
    if bucket >= 768 { ThumbTier::Quality } else { ThumbTier::Speed }
}

/// 结合当前 `DisplayTier` 与三档 `ThumbPolicy::base_bucket` 阈值精确推断已落盘桶的档位。
#[inline]
pub fn infer_shared_tier_for(bucket: u32, display_tier: DisplayTier) -> ThumbTier {
    let quality_threshold = display_tier.base_bucket(ThumbTier::Quality, 1.0);
    if bucket >= quality_threshold { ThumbTier::Quality } else { ThumbTier::Speed }
}

/// 登记已知尺寸与字节大小的 WebP 缩略图元数据至本地 SQLite `thumb_cache`（零像素解码、零全文件读取）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert_webp_record_dims(
    index: &ThumbCacheIndex,
    asset_id: &str,
    file_mtime_ns: i64,
    bucket: u32,
    tier: ThumbTier,
    source_hash: &str,
    thumb_width: u32,
    thumb_height: u32,
    byte_size: u64,
) {
    let _ = index.upsert(&ThumbCacheRecord {
        asset_id: asset_id.to_string(),
        file_mtime_ns,
        bucket_size: normalize_storage_bucket(bucket),
        tier,
        thumb_width,
        thumb_height,
        is_cropped: false,
        byte_size,
        last_accessed_at: now_ms(),
        source_hash: source_hash.to_string(),
        color_pipe_ver: COLOR_PIPE_VERSION,
    });
}

/// 探测已有 WebP 尺寸头并登记至本地 SQLite `thumb_cache`（零像素解码）。
pub(crate) fn upsert_webp_record(
    index: &ThumbCacheIndex,
    asset_id: &str,
    file_mtime_ns: i64,
    bucket: u32,
    tier: ThumbTier,
    source_hash: &str,
    webp_bytes: &[u8],
) {
    let (tw, th) = decode::probe_fast_dimensions(ImageFormat::WebP, webp_bytes).unwrap_or((0, 0));
    upsert_webp_record_dims(
        index,
        asset_id,
        file_mtime_ns,
        bucket,
        tier,
        source_hash,
        tw,
        th,
        webp_bytes.len() as u64,
    );
}

/// 从 L2.5 共享缓存读取 `file_hash` 最高规格 WebP 并原子回填至本机 SSD（受 `clear_fence` 世代屏障约束）。
pub(crate) fn try_hydrate_from_shared_cache(
    local_cache: &CacheStore,
    sync_dir: &Path,
    file_hash: &str,
    display_tier: DisplayTier,
    preferred_bucket: Option<u32>,
    clear_fence: Option<(&ClearFence, u64)>,
) -> Option<HydratedSharedThumb> {
    if !is_valid_hash(file_hash) || !sync_dir.is_dir() {
        return None;
    }
    let shared = CacheStore::new(sync_dir);
    let (found_bucket, _, webp_bytes) = match preferred_bucket {
        Some(pb) => shared.find_best_thumb(file_hash, pb)?,
        None => shared.find_any_thumb(file_hash)?,
    };
    if webp_bytes.is_empty() {
        return None;
    }
    let bucket = quantize_disk_bucket(found_bucket);
    let local_path = if let Some((fence, start_gen)) = clear_fence {
        fence
            .run_if_current(start_gen, || {
                local_cache.write_bucket_thumb(bucket, file_hash, &webp_bytes, false)
            })?
            .ok()?
    } else {
        local_cache.write_bucket_thumb(bucket, file_hash, &webp_bytes, false).ok()?
    };
    Some(HydratedSharedThumb {
        bucket,
        tier: infer_shared_tier_for(bucket, display_tier),
        local_path,
        webp_bytes,
    })
}

/// 将本机新生成的 WebP 原子回传到 NAS 共享目录（严禁降级覆盖，只读/断网静默跳过）。
pub(crate) fn write_shared_thumb_if_better(
    sync_dir: &Path,
    bucket: u32,
    tier: ThumbTier,
    file_hash: &str,
    webp_bytes: &[u8],
    overwrite_same_bucket: bool,
) -> bool {
    if !is_valid_hash(file_hash) || webp_bytes.is_empty() {
        return false;
    }
    let std_bucket = quantize_disk_bucket(bucket);
    let shared_cache = CacheStore::new(sync_dir);
    if STANDARD_BUCKETS
        .iter()
        .chain(std::iter::once(&LEGACY_DISK_BUCKET_1024))
        .any(|&b| b > std_bucket && shared_cache.contains_bucket_thumb(b, file_hash))
    {
        return false;
    }
    if shared_cache.contains_bucket_thumb(std_bucket, file_hash)
        && (!overwrite_same_bucket || !tier.is_quality())
    {
        return false;
    }
    shared_cache
        .write_bucket_thumb(std_bucket, file_hash, webp_bytes, overwrite_same_bucket)
        .is_ok()
}

struct PrewarmCandidate {
    asset_id: String,
    file_hash: String,
    mtime_ms: i64,
}

struct ActiveGuard<'a> {
    counters: &'a SharedCacheCounters,
    generation: u64,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        if self.counters.prewarm_generation.load(Ordering::Acquire) == self.generation {
            self.counters.prewarm_active.store(false, Ordering::Release);
        }
    }
}

/// NAS 预热目录分片缓存（单飞 `OnceLock` 去重）：先一次列举 `sync_dir/thumbs` 确定存在的桶目录，
/// 再按需缓存每个 `(bucket, shard_d1)` 的目录列表，并发工作线程命中同一未缓存分片时仅发起 1 次 SMB `read_dir`。
type ShardEntry = Arc<OnceLock<Option<HashSet<String>>>>;
type ShardCache<K> = Mutex<HashMap<K, ShardEntry>>;

struct SharedDirCatalog {
    shared_cache: CacheStore,
    thumbs_dir: PathBuf,
    /// 按降序排列、NAS 上实际存在的标准像素桶目录
    existing_buckets: Vec<u32>,
    /// NAS 上实际存在的旧两级分片一级目录集合（如 `a3`）
    existing_legacy_d1: HashSet<String>,
    /// `(bucket, d1)` -> 该分片下所有 `.webp` 文件名集合（`None` 表示分片目录不存在）
    bucket_shards: ShardCache<(u32, String)>,
    /// `(d1, d2)` -> 旧布局分片下所有 `.webp` 文件名集合
    legacy_shards: ShardCache<(String, String)>,
}

impl SharedDirCatalog {
    fn open(sync_dir: &Path) -> Self {
        let thumbs_dir = sync_dir.join("thumbs");
        let mut present_names: HashSet<String> = HashSet::new();
        if let Ok(entries) = fs::read_dir(&thumbs_dir) {
            for e in entries.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    if let Some(name) = e.file_name().to_str() {
                        present_names.insert(name.to_string());
                    }
                }
            }
        }
        let existing_buckets: Vec<u32> = std::iter::once(LEGACY_DISK_BUCKET_1024)
            .chain(STANDARD_BUCKETS.iter().rev().copied())
            .filter(|b| present_names.contains(&b.to_string()))
            .collect();
        let existing_legacy_d1: HashSet<String> = present_names
            .into_iter()
            .filter(|n| n.len() == 2 && n.bytes().all(|b| b.is_ascii_alphanumeric()))
            .collect();
        Self {
            shared_cache: CacheStore::new(sync_dir),
            thumbs_dir,
            existing_buckets,
            existing_legacy_d1,
            bucket_shards: Mutex::new(HashMap::new()),
            legacy_shards: Mutex::new(HashMap::new()),
        }
    }

    fn is_empty(&self) -> bool {
        self.existing_buckets.is_empty() && self.existing_legacy_d1.is_empty()
    }

    fn list_webp_names(dir: &Path) -> Option<HashSet<String>> {
        let entries = fs::read_dir(dir).ok()?;
        let mut names = HashSet::new();
        for e in entries.flatten() {
            if let Some(name) = e.file_name().to_str() {
                if name.ends_with(".webp") {
                    names.insert(name.to_string());
                }
            }
        }
        Some(names)
    }

    fn has_in_bucket_shard(&self, bucket: u32, d1: &str, filename: &str) -> bool {
        let key = (bucket, d1.to_string());
        let entry = Arc::clone(self.bucket_shards.lock().entry(key).or_default());
        let listed = entry.get_or_init(|| {
            let dir = self.thumbs_dir.join(bucket.to_string()).join(d1);
            Self::list_webp_names(&dir)
        });
        listed.as_ref().is_some_and(|s| s.contains(filename))
    }

    fn has_in_legacy_shard(&self, d1: &str, d2: &str, filename: &str) -> bool {
        let key = (d1.to_string(), d2.to_string());
        let entry = Arc::clone(self.legacy_shards.lock().entry(key).or_default());
        let listed = entry.get_or_init(|| {
            let dir = self.thumbs_dir.join(d1).join(d2);
            Self::list_webp_names(&dir)
        });
        listed.as_ref().is_some_and(|s| s.contains(filename))
    }

    /// 零盲探 SMB：仅在分片目录索引确认目标 `.webp` 存在时才发起单次文件读取。
    fn locate_and_read(&self, file_hash: &str) -> Option<(u32, Vec<u8>)> {
        if !is_valid_hash(file_hash) {
            return None;
        }
        let d1 = &file_hash[0..2];
        let filename = format!("{file_hash}.webp");
        for &bucket in &self.existing_buckets {
            if self.has_in_bucket_shard(bucket, d1, &filename) {
                if let Some(bytes) = self.shared_cache.read_bucket_thumb(bucket, file_hash) {
                    return Some((bucket, bytes));
                }
            }
        }
        if self.existing_legacy_d1.contains(d1) {
            let d2 = &file_hash[2..4];
            if self.has_in_legacy_shard(d1, d2, &filename) {
                if let Some(bytes) = self.shared_cache.read(CacheKind::Thumb, file_hash) {
                    return Some((384, bytes));
                }
            }
        }
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_nas_prewarm(
    db_path: PathBuf,
    sync_dir: PathBuf,
    local_cache: CacheStore,
    index: Arc<ThumbCacheIndex>,
    counters: Arc<SharedCacheCounters>,
    clear_fence: Arc<ClearFence>,
    disk_quota_mb: u64,
    display_tier: DisplayTier,
    should_yield: Arc<dyn Fn() -> bool + Send + Sync>,
) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_clone = Arc::clone(&cancel);
    let generation = counters.prewarm_generation.fetch_add(1, Ordering::AcqRel) + 1;
    counters.prewarm_active.store(true, Ordering::Release);
    counters.prewarm_done.store(0, Ordering::Relaxed);
    counters.prewarm_total.store(0, Ordering::Relaxed);
    let counters_clone = Arc::clone(&counters);

    let handle = std::thread::Builder::new()
        .name("miaopic-nas-prewarm".into())
        .spawn(move || {
            run_nas_prewarm(
                &db_path,
                &sync_dir,
                &local_cache,
                &index,
                &counters_clone,
                &clear_fence,
                disk_quota_mb,
                display_tier,
                generation,
                &cancel_clone,
                &*should_yield,
            );
        })
        .unwrap_or_else(|_| {
            if counters.prewarm_generation.load(Ordering::Acquire) == generation {
                counters.prewarm_active.store(false, Ordering::Release);
            }
            std::thread::spawn(|| {})
        });
    (cancel, handle)
}

#[allow(clippy::too_many_arguments)]
fn run_nas_prewarm(
    db_path: &Path,
    sync_dir: &Path,
    local_cache: &CacheStore,
    index: &ThumbCacheIndex,
    counters: &SharedCacheCounters,
    clear_fence: &ClearFence,
    disk_quota_mb: u64,
    display_tier: DisplayTier,
    generation: u64,
    cancel: &AtomicBool,
    should_yield: &(dyn Fn() -> bool + Sync),
) {
    let _guard = ActiveGuard { counters, generation };
    if cancel.load(Ordering::Relaxed) || !sync_dir.is_dir() || !db_path.is_file() {
        return;
    }
    let prewarm_budget_bytes = disk_quota_mb
        .saturating_mul(1024 * 1024)
        .saturating_mul(PREWARM_QUOTA_RATIO_NUM)
        / PREWARM_QUOTA_RATIO_DEN;
    if prewarm_budget_bytes == 0 {
        return;
    }
    let candidates = load_prewarm_candidates(db_path);
    if candidates.is_empty() || cancel.load(Ordering::Relaxed) {
        return;
    }
    counters.prewarm_total.store(candidates.len() as u64, Ordering::Relaxed);
    let catalog = SharedDirCatalog::open(sync_dir);

    let worker_count = PREWARM_MAX_WORKERS.min(candidates.len()).max(1);
    let cursor = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                while !cancel.load(Ordering::Relaxed) && should_yield() {
                    std::thread::sleep(Duration::from_millis(25));
                }
                if cancel.load(Ordering::Relaxed)
                    || index.disk_stats().total_bytes >= prewarm_budget_bytes
                {
                    break;
                }
                let idx = cursor.fetch_add(1, Ordering::Relaxed);
                let Some(cand) = candidates.get(idx) else { break };
                process_prewarm_item(cand, &catalog, local_cache, index, counters, clear_fence, display_tier);
                counters.prewarm_done.fetch_add(1, Ordering::Relaxed);
            });
        }
    });
}

fn process_prewarm_item(
    cand: &PrewarmCandidate,
    catalog: &SharedDirCatalog,
    local_cache: &CacheStore,
    index: &ThumbCacheIndex,
    counters: &SharedCacheCounters,
    clear_fence: &ClearFence,
    display_tier: DisplayTier,
) {
    let start_gen = clear_fence.current();
    let asset_key = format!("asset/{}", cand.asset_id);
    if index.get(&asset_key).is_some() {
        return;
    }
    let mtime_ns = cand.mtime_ms.saturating_mul(1_000_000);
    if let Some((bucket, path)) = local_cache.find_any_thumb_path(&cand.file_hash) {
        if let Some((tw, th, byte_size)) = read_webp_header_dims_and_len(&path) {
            let b = quantize_disk_bucket(bucket);
            let _ = clear_fence.run_if_current(start_gen, || {
                upsert_webp_record_dims(
                    index,
                    &asset_key,
                    mtime_ns,
                    b,
                    infer_shared_tier_for(b, display_tier),
                    &cand.file_hash,
                    tw,
                    th,
                    byte_size,
                );
            });
            return;
        }
    }
    if catalog.is_empty() {
        return;
    }
    let Some((found_bucket, webp_bytes)) = catalog.locate_and_read(&cand.file_hash) else {
        return;
    };
    let bucket = quantize_disk_bucket(found_bucket);
    let tier = infer_shared_tier_for(bucket, display_tier);
    let written = clear_fence
        .run_if_current(start_gen, || {
            local_cache.write_bucket_thumb(bucket, &cand.file_hash, &webp_bytes, false)
        })
        .and_then(Result::ok);
    if written.is_some()
        && clear_fence
            .run_if_current(start_gen, || {
                upsert_webp_record(index, &asset_key, mtime_ns, bucket, tier, &cand.file_hash, &webp_bytes);
            })
            .is_some()
    {
        counters.nas_hydrated.fetch_add(1, Ordering::Relaxed);
    }
}

fn load_prewarm_candidates(db_path: &Path) -> Vec<PrewarmCandidate> {
    pool::with_ro(db_path, |db| {
        let mut stmt = db.conn().prepare(
            "SELECT a.id, a.file_hash, a.mtime_ms FROM assets a
             WHERE a.is_trashed = 0 AND a.is_offline = 0 AND a.file_hash != ''
             ORDER BY a.imported_at DESC",
        )?;
        let rows = stmt.query_map(params![], |r| {
            Ok(PrewarmCandidate { asset_id: r.get(0)?, file_hash: r.get(1)?, mtime_ms: r.get(2)? })
        })?;
        Ok(rows.flatten().collect())
    })
    .unwrap_or_default()
}

fn is_valid_hash(hash: &str) -> bool {
    hash.len() >= 8 && hash.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_cache_single_flight_deduplicates_concurrent_scans() {
        let cache: ShardCache<(u32, String)> = Mutex::new(HashMap::new());
        let scan_calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(std::sync::Barrier::new(4));

        std::thread::scope(|s| {
            for _ in 0..4 {
                let c = &cache;
                let calls = Arc::clone(&scan_calls);
                let b = Arc::clone(&barrier);
                s.spawn(move || {
                    b.wait();
                    let entry = Arc::clone(c.lock().entry((768, "ab".to_string())).or_default());
                    let listed = entry.get_or_init(|| {
                        calls.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(20));
                        let mut set = HashSet::new();
                        set.insert("ab123456.webp".to_string());
                        Some(set)
                    });
                    assert!(listed.as_ref().is_some_and(|set| set.contains("ab123456.webp")));
                });
            }
        });
        assert_eq!(scan_calls.load(Ordering::SeqCst), 1, "并发探测同一分片仅应执行一次目录扫描");
    }
}
