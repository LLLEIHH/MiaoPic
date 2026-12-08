//! NAS 协作模式 L2.5 共享缩略图缓存与后台低并发配额预热。
//!
//! ## 层级职责
//! - **L2.5 共享层**：`<NAS目录>/.miaopic-sync/thumbs/{bucket}/{h0..2}/{file_hash}.webp`
//!   （兼容历史平铺路径 `thumbs/{h0..2}/{h2..4}/{file_hash}.webp`）。
//! - **绝不共享 SQLite**：`thumb_cache.db` 始终独享于每台电脑本机 SSD，规避 SMB 多端写锁损坏。
//! - **零原图读取拉取**：新成员凭借同步到本地 DB 的 `file_hash`，视口命中 L2.5 时仅从 NAS 拉取
//!   ~60KB WebP 并拷贝回填至本机 SSD + 登记 `thumb_cache.db`，彻底绕过数十 MB 原图解码。
//! - **只读权限安全**：写回 NAS 一律走唯一临时文件 `.part` + 原子 `rename`，若权限不足或断网静默降级。
//! - **配额约束预热**：后台低并发（最多 4 线程）按导入时间倒序预热，达到本机配额 70% 即主动停止，
//!   避免“下载 → 本机 LRU 淘汰 → 再下载”抖动循环。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::params;

use crate::db::pool;

use super::cache::CacheStore;
use super::decode;
use super::format::ImageFormat;
use super::thumb_db::{ThumbCacheIndex, ThumbCacheRecord};
use super::thumb_policy::{quantize_disk_bucket, ThumbTier, STANDARD_BUCKETS};

/// NAS 团队共享基准像素桶（768px 质量档，兼顾 2K/4K 清晰度与体积）。
pub const SHARED_NAS_THUMB_BUCKET: u32 = 768;

/// 后台预热占本地 SSD 配额的安全上限比例（70%，留出 30% 缓冲防 LRU 抖动）。
pub const PREWARM_QUOTA_RATIO_NUM: u64 = 7;
pub const PREWARM_QUOTA_RATIO_DEN: u64 = 10;

/// 后台预热并发线程上限（保护局域网 NAS 机械盘 I/O，避免小文件风暴）。
const PREWARM_MAX_WORKERS: usize = 4;

/// 命中 L2.5 NAS 共享缓存并已拷贝回填至本地 SSD 的结果。
#[derive(Debug, Clone)]
pub(crate) struct HydratedSharedThumb {
    pub bucket: u32,
    pub tier: ThumbTier,
    pub local_path: PathBuf,
    pub webp_bytes: Vec<u8>,
}

/// L2.5 共享缓存与后台预热的线程安全统计计数器。
#[derive(Debug, Default)]
pub struct SharedCacheCounters {
    pub nas_hydrated: AtomicU64,
    pub nas_uploaded: AtomicU64,
    pub prewarm_active: AtomicBool,
    pub prewarm_done: AtomicU64,
    pub prewarm_total: AtomicU64,
    pub prewarm_generation: AtomicU64,
}

/// L2.5 共享缓存与后台预热的统计快照。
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

/// 推断从共享目录读取到的缩略图对应的画质档位（≥ 768px 视为质量档，否则视为性能档）。
#[inline]
pub fn infer_shared_tier(bucket: u32) -> ThumbTier {
    if bucket >= SHARED_NAS_THUMB_BUCKET {
        ThumbTier::Quality
    } else {
        ThumbTier::Speed
    }
}

/// 尝试从 L2.5 共享缓存读取 `file_hash` 对应的最高规格 WebP，并原子拷贝回填至本机 SSD。
pub(crate) fn try_hydrate_from_shared_cache(
    local_cache: &CacheStore,
    sync_dir: &Path,
    file_hash: &str,
) -> Option<HydratedSharedThumb> {
    if !is_valid_hash(file_hash) || !sync_dir.is_dir() {
        return None;
    }
    let shared_cache = CacheStore::new(sync_dir);
    let (found_bucket, _remote_path, webp_bytes) = shared_cache.find_any_thumb(file_hash)?;
    if webp_bytes.is_empty() {
        return None;
    }
    let bucket = quantize_disk_bucket(found_bucket);
    let local_path = local_cache
        .write_bucket_thumb(bucket, file_hash, &webp_bytes, false)
        .ok()?;
    Some(HydratedSharedThumb {
        bucket,
        tier: infer_shared_tier(bucket),
        local_path,
        webp_bytes,
    })
}

/// 将本机新生成的 WebP 原子回传一份到 NAS 共享目录（严禁覆盖降级；只读权限/断网静默跳过）。
///
/// 返回 `true` 表示实际写入了一份新的/更高画质的共享 WebP。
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

    // 若 NAS 已存在更高像素桶的缩略图，绝不写入更低规格，防止空间膨胀或降质
    for &b in STANDARD_BUCKETS.iter().rev() {
        if b > std_bucket && shared_cache.contains_bucket_thumb(b, file_hash) {
            return false;
        }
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

/// 在独立后台线程执行受配额约束的 NAS L2.5 缩略图预热（仅做 WebP 拷贝 + 30 字节头探测，零解码 CPU、零原图 SMB stat）。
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
            run_nas_prewarm(
                &db_path,
                &sync_dir,
                &local_cache,
                &index,
                &counters_clone,
                disk_quota_mb,
                generation,
                &cancel_clone,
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
    let _guard = ActiveGuard {
        counters,
        generation,
    };

    if cancel.load(Ordering::Relaxed) || !sync_dir.is_dir() || !db_path.is_file() {
        return;
    }

    let quota_bytes = disk_quota_mb.saturating_mul(1024 * 1024);
    let prewarm_budget_bytes = quota_bytes
        .saturating_mul(PREWARM_QUOTA_RATIO_NUM)
        / PREWARM_QUOTA_RATIO_DEN;
    if prewarm_budget_bytes == 0 {
        return;
    }

    let candidates = load_prewarm_candidates(db_path);
    if candidates.is_empty() || cancel.load(Ordering::Relaxed) {
        return;
    }
    counters
        .prewarm_total
        .store(candidates.len() as u64, Ordering::Relaxed);

    let worker_count = PREWARM_MAX_WORKERS.min(candidates.len()).max(1);
    let cursor = AtomicUsize::new(0);
    let candidates_ref = &candidates;
    let cursor_ref = &cursor;

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if index.disk_stats().total_bytes >= prewarm_budget_bytes {
                        break;
                    }
                    let idx = cursor_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= candidates_ref.len() {
                        break;
                    }
                    process_prewarm_item(
                        &candidates_ref[idx],
                        sync_dir,
                        local_cache,
                        index,
                        counters,
                    );
                    counters.prewarm_done.fetch_add(1, Ordering::Relaxed);
                }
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

    // 直接采用本地 DB 已记录的毫秒级 mtime（零 NAS 原图 SMB stat()，与 ThumbEngine 毫秒兼容比对严格对齐）
    let mtime_ns = cand.mtime_ms.saturating_mul(1_000_000);

    // 1) 若本机 SSD 磁盘已有同哈希缩略图，仅补登 SQLite 索引，零 NAS I/O
    if let Some((bucket, _path, bytes)) = local_cache.find_any_thumb(&cand.file_hash) {
        let (tw, th) = decode::probe_fast_dimensions(ImageFormat::WebP, &bytes).unwrap_or((0, 0));
        let _ = index.upsert(&ThumbCacheRecord {
            asset_id: asset_key,
            file_mtime_ns: mtime_ns,
            bucket_size: quantize_disk_bucket(bucket),
            tier: infer_shared_tier(bucket),
            thumb_width: tw,
            thumb_height: th,
            is_cropped: false,
            byte_size: bytes.len() as u64,
            last_accessed_at: now_ms(),
            source_hash: cand.file_hash.clone(),
        });
        return;
    }

    // 2) 从 NAS L2.5 拷贝一份 WebP 到本机 SSD 并登记 SQLite（纯文件复制 + 30B 头探测，零像素解码）
    if let Some(hydrated) =
        try_hydrate_from_shared_cache(local_cache, sync_dir, &cand.file_hash)
    {
        let (tw, th) =
            decode::probe_fast_dimensions(ImageFormat::WebP, &hydrated.webp_bytes).unwrap_or((0, 0));
        let _ = index.upsert(&ThumbCacheRecord {
            asset_id: asset_key,
            file_mtime_ns: mtime_ns,
            bucket_size: hydrated.bucket,
            tier: hydrated.tier,
            thumb_width: tw,
            thumb_height: th,
            is_cropped: false,
            byte_size: hydrated.webp_bytes.len() as u64,
            last_accessed_at: now_ms(),
            source_hash: cand.file_hash.clone(),
        });
        counters.nas_hydrated.fetch_add(1, Ordering::Relaxed);
    }
}

fn load_prewarm_candidates(db_path: &Path) -> Vec<PrewarmCandidate> {
    pool::with_ro(db_path, |db| {
        let mut stmt = db
            .conn()
            .prepare(
                "SELECT a.id, a.file_hash, a.mtime_ms
                 FROM assets a
                 WHERE a.is_trashed = 0 AND a.is_offline = 0 AND a.file_hash != ''
                 ORDER BY a.imported_at DESC",
            )
            .map_err(|e| crate::error::MiaoError::DbMigration(e.to_string()))?;
        let rows = stmt
            .query_map(params![], |r| {
                Ok(PrewarmCandidate {
                    asset_id: r.get(0)?,
                    file_hash: r.get(1)?,
                    mtime_ms: r.get(2)?,
                })
            })
            .map_err(|e| crate::error::MiaoError::DbMigration(e.to_string()))?;
        Ok(rows.flatten().collect())
    })
    .unwrap_or_default()
}

fn is_valid_hash(hash: &str) -> bool {
    hash.len() >= 8 && hash.chars().all(|c| c.is_ascii_hexdigit())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
