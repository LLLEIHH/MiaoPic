//! NAS 协作模式 L2.5 共享缩略图缓存与后台低并发配额预热。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use rusqlite::params;

use crate::db::migrate::now_ms;
use crate::db::pool;

use super::cache::CacheStore;
use super::decode;
use super::format::ImageFormat;
use super::thumb_db::{ThumbCacheIndex, ThumbCacheRecord, COLOR_PIPE_VERSION};
use super::thumb_policy::{quantize_disk_bucket, ThumbTier, STANDARD_BUCKETS};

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

#[inline]
pub fn infer_shared_tier(bucket: u32) -> ThumbTier {
    if bucket >= SHARED_NAS_THUMB_BUCKET { ThumbTier::Quality } else { ThumbTier::Speed }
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
    let _ = index.upsert(&ThumbCacheRecord {
        asset_id: asset_id.to_string(),
        file_mtime_ns,
        bucket_size: quantize_disk_bucket(bucket),
        tier,
        thumb_width: tw,
        thumb_height: th,
        is_cropped: false,
        byte_size: webp_bytes.len() as u64,
        last_accessed_at: now_ms(),
        source_hash: source_hash.to_string(),
        color_pipe_ver: COLOR_PIPE_VERSION,
    });
}

/// 从 L2.5 共享缓存读取 `file_hash` 最高规格 WebP 并原子回填至本机 SSD。
pub(crate) fn try_hydrate_from_shared_cache(
    local_cache: &CacheStore,
    sync_dir: &Path,
    file_hash: &str,
) -> Option<HydratedSharedThumb> {
    if !is_valid_hash(file_hash) || !sync_dir.is_dir() {
        return None;
    }
    let (found_bucket, _, webp_bytes) = CacheStore::new(sync_dir).find_any_thumb(file_hash)?;
    if webp_bytes.is_empty() {
        return None;
    }
    let bucket = quantize_disk_bucket(found_bucket);
    let local_path = local_cache.write_bucket_thumb(bucket, file_hash, &webp_bytes, false).ok()?;
    Some(HydratedSharedThumb { bucket, tier: infer_shared_tier(bucket), local_path, webp_bytes })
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
        .rev()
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

pub(crate) fn spawn_nas_prewarm(
    db_path: PathBuf,
    sync_dir: PathBuf,
    local_cache: CacheStore,
    index: Arc<ThumbCacheIndex>,
    counters: Arc<SharedCacheCounters>,
    disk_quota_mb: u64,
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
            run_nas_prewarm(&db_path, &sync_dir, &local_cache, &index, &counters_clone, disk_quota_mb, generation, &cancel_clone);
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
    disk_quota_mb: u64,
    generation: u64,
    cancel: &AtomicBool,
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

    let worker_count = PREWARM_MAX_WORKERS.min(candidates.len()).max(1);
    let cursor = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                if cancel.load(Ordering::Relaxed) || index.disk_stats().total_bytes >= prewarm_budget_bytes {
                    break;
                }
                let idx = cursor.fetch_add(1, Ordering::Relaxed);
                let Some(cand) = candidates.get(idx) else { break };
                process_prewarm_item(cand, sync_dir, local_cache, index, counters);
                counters.prewarm_done.fetch_add(1, Ordering::Relaxed);
            });
        }
    });
}

fn process_prewarm_item(
    cand: &PrewarmCandidate,
    sync_dir: &Path,
    local_cache: &CacheStore,
    index: &ThumbCacheIndex,
    counters: &SharedCacheCounters,
) {
    let asset_key = format!("asset/{}", cand.asset_id);
    if index.get(&asset_key).is_some() {
        return;
    }
    let mtime_ns = cand.mtime_ms.saturating_mul(1_000_000);
    if let Some((bucket, _, bytes)) = local_cache.find_any_thumb(&cand.file_hash) {
        upsert_webp_record(index, &asset_key, mtime_ns, bucket, infer_shared_tier(bucket), &cand.file_hash, &bytes);
        return;
    }
    if let Some(h) = try_hydrate_from_shared_cache(local_cache, sync_dir, &cand.file_hash) {
        upsert_webp_record(index, &asset_key, mtime_ns, h.bucket, h.tier, &cand.file_hash, &h.webp_bytes);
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
