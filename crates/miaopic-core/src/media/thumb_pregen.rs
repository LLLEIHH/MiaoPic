//! 低占用后台全库/入库缩略图预生成器（OS 低优先级单线程 + 零内存 LRU 污染 + 85% 配额水位 + 视口让行）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use rusqlite::params;

use crate::db::migrate::now_ms;
use crate::db::{Db, OpenMode};

use super::cache::read_webp_header_dims_and_len;
use super::thumb_db::{ThumbCacheRecord, COLOR_PIPE_VERSION};
use super::thumb_engine::{mtime_matches, read_mtime_ns, ThumbEngine};
use super::thumb_generate::generate_bucket_thumb_core;
use super::thumb_policy::{quantize_disk_bucket, DisplayTier, ThumbTier};
use super::thumb_shared::{
    infer_shared_tier_for, try_hydrate_from_shared_cache, upsert_webp_record,
    upsert_webp_record_dims,
};

pub const PREGEN_QUOTA_RATIO_NUM: u64 = 85;
pub const PREGEN_QUOTA_RATIO_DEN: u64 = 100;

#[derive(Debug, Default)]
pub struct BgPregenCounters {
    pub active: AtomicBool,
    pub paused: AtomicBool,
    pub quota_reached: AtomicBool,
    pub done: AtomicU64,
    pub generated: AtomicU64,
    pub total: AtomicU64,
    pub generation: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BgPregenStats {
    pub active: bool,
    pub paused: bool,
    pub quota_reached: bool,
    pub done: u64,
    pub generated: u64,
    pub total: u64,
}

impl BgPregenCounters {
    pub fn snapshot(&self) -> BgPregenStats {
        BgPregenStats {
            active: self.active.load(Ordering::Acquire),
            paused: self.paused.load(Ordering::Acquire),
            quota_reached: self.quota_reached.load(Ordering::Acquire),
            done: self.done.load(Ordering::Relaxed),
            generated: self.generated.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
        }
    }
}

struct PregenCandidate {
    asset_id: String,
    source_path: PathBuf,
    file_hash: String,
    mtime_ms: i64,
}

struct ActiveGuard<'a> {
    counters: &'a BgPregenCounters,
    generation: u64,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        if self.counters.generation.load(Ordering::Acquire) == self.generation {
            self.counters.paused.store(false, Ordering::Release);
            self.counters.active.store(false, Ordering::Release);
        }
    }
}

/// 启动单线程低优先级后台缩略图预生成（持有 `Weak<ThumbEngine>` 杜绝循环引用）。
pub(crate) fn spawn_bg_pregen(
    engine_weak: Weak<ThumbEngine>,
    counters: Arc<BgPregenCounters>,
    db_path: PathBuf,
    target_bucket: u32,
) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_clone = Arc::clone(&cancel);
    let generation = counters.generation.fetch_add(1, Ordering::AcqRel) + 1;
    counters.active.store(true, Ordering::Release);
    counters.paused.store(false, Ordering::Release);
    counters.quota_reached.store(false, Ordering::Release);
    counters.done.store(0, Ordering::Relaxed);
    counters.generated.store(0, Ordering::Relaxed);
    counters.total.store(0, Ordering::Relaxed);
    let counters_clone = Arc::clone(&counters);
    let bucket = quantize_disk_bucket(target_bucket);

    let handle = std::thread::Builder::new()
        .name("miaopic-thumb-pregen".into())
        .spawn(move || {
            lower_current_thread_priority();
            run_bg_pregen(engine_weak, &counters_clone, &db_path, bucket, generation, &cancel_clone);
        })
        .unwrap_or_else(|_| {
            if counters.generation.load(Ordering::Acquire) == generation {
                counters.active.store(false, Ordering::Release);
            }
            std::thread::spawn(|| {})
        });
    (cancel, handle)
}

fn run_bg_pregen(
    engine_weak: Weak<ThumbEngine>,
    counters: &BgPregenCounters,
    db_path: &Path,
    bucket: u32,
    generation: u64,
    cancel: &AtomicBool,
) {
    let _guard = ActiveGuard { counters, generation };
    if cancel.load(Ordering::Relaxed) || !db_path.is_file() {
        return;
    }
    let candidates = load_pregen_candidates(db_path);
    if candidates.is_empty() || cancel.load(Ordering::Relaxed) {
        return;
    }
    counters.total.store(candidates.len() as u64, Ordering::Relaxed);

    for cand in &candidates {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(engine) = engine_weak.upgrade() else { break };

        let cfg = engine.config_snapshot();
        let (tier, display_tier, sync_dir) = (cfg.tier, cfg.display_tier, cfg.sync_thumbs_dir);
        let budget_bytes = cfg
            .disk_quota_mb
            .saturating_mul(1024 * 1024)
            .saturating_mul(PREGEN_QUOTA_RATIO_NUM)
            / PREGEN_QUOTA_RATIO_DEN;

        let asset_key = format!("asset/{}", cand.asset_id);
        let db_mtime_ns = cand.mtime_ms.saturating_mul(1_000_000);
        let start_gen = engine.clear_fence().current();

        // 1) 快速跳过已就绪缩略图
        if let Some(rec) = engine.index().get(&asset_key) {
            let mtime_ok = db_mtime_ns == 0 || mtime_matches(rec.file_mtime_ns, db_mtime_ns);
            if mtime_ok
                && rec.bucket_size >= bucket
                && rec.tier >= tier
                && rec.color_pipe_ver >= COLOR_PIPE_VERSION
                && !rec.source_hash.is_empty()
                && engine.cache().contains_bucket_thumb(rec.bucket_size, &rec.source_hash)
            {
                counters.done.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        }

        // 2) 本地 SSD 85% 安全配额水位保护
        if budget_bytes > 0 && engine.index().disk_stats().total_bytes >= budget_bytes {
            counters.quota_reached.store(true, Ordering::Release);
            break;
        }

        // 3) 视口高速滚动或存在前景任务时主动让行
        while !cancel.load(Ordering::Relaxed) && engine.should_yield_background() {
            counters.paused.store(true, Ordering::Release);
            sleep_cancellable(Duration::from_millis(70), cancel);
        }
        counters.paused.store(false, Ordering::Release);
        if cancel.load(Ordering::Relaxed) {
            break;
        }

        // 4) 前景在途或本机/NAS 已有同哈希 WebP 直接复用
        if engine.is_asset_inflight(&asset_key)
            || try_index_existing_by_hash(
                &engine,
                &asset_key,
                &cand.file_hash,
                db_mtime_ns,
                bucket,
                tier,
                display_tier,
                sync_dir.as_deref(),
                start_gen,
            )
        {
            counters.done.fetch_add(1, Ordering::Relaxed);
            continue;
        }

        // 5) 受全局 DecodeGate 限流，从原图静默生成磁盘 WebP（绝不写入内存 LRU）
        let t0 = Instant::now();
        let did_heavy = generate_one_to_disk(
            &engine,
            &asset_key,
            &cand.source_path,
            &cand.file_hash,
            db_mtime_ns,
            bucket,
            tier,
            display_tier,
            sync_dir,
            start_gen,
            cancel,
        );
        counters.done.fetch_add(1, Ordering::Relaxed);
        if did_heavy {
            counters.generated.fetch_add(1, Ordering::Relaxed);
            let pace_ms = (t0.elapsed().as_millis() as u64).clamp(12, 40);
            sleep_cancellable(Duration::from_millis(pace_ms), cancel);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn try_index_existing_by_hash(
    engine: &ThumbEngine,
    asset_key: &str,
    file_hash: &str,
    mtime_ns: i64,
    target_bucket: u32,
    target_tier: ThumbTier,
    display_tier: DisplayTier,
    sync_dir: Option<&Path>,
    start_gen: u64,
) -> bool {
    let hash = file_hash.trim();
    if hash.len() < 8 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    if let Some((found_bucket, path)) = engine.cache().find_any_thumb_path(hash) {
        let b = quantize_disk_bucket(found_bucket);
        let inferred = infer_shared_tier_for(b, display_tier);
        if b >= target_bucket && inferred >= target_tier {
            if let Some((tw, th, byte_size)) = read_webp_header_dims_and_len(&path) {
                let _ = engine.clear_fence().run_if_current(start_gen, || {
                    upsert_webp_record_dims(
                        engine.index(),
                        asset_key,
                        mtime_ns,
                        b,
                        inferred,
                        hash,
                        tw,
                        th,
                        byte_size,
                    );
                });
                return true;
            }
        }
    }
    if let Some(dir) = sync_dir {
        if let Some(h) = try_hydrate_from_shared_cache(
            engine.cache(),
            dir,
            hash,
            display_tier,
            Some(target_bucket),
            Some((engine.clear_fence(), start_gen)),
        ) {
            if h.bucket >= target_bucket && h.tier >= target_tier {
                if engine
                    .clear_fence()
                    .run_if_current(start_gen, || {
                        upsert_webp_record(
                            engine.index(),
                            asset_key,
                            mtime_ns,
                            h.bucket,
                            h.tier,
                            hash,
                            &h.webp_bytes,
                        );
                    })
                    .is_some()
                {
                    engine.shared_counters().nas_hydrated.fetch_add(1, Ordering::Relaxed);
                }
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn generate_one_to_disk(
    engine: &Arc<ThumbEngine>,
    asset_key: &str,
    source_path: &Path,
    db_file_hash: &str,
    db_mtime_ns: i64,
    bucket: u32,
    tier: ThumbTier,
    display_tier: DisplayTier,
    sync_dir: Option<PathBuf>,
    start_gen: u64,
    cancel: &AtomicBool,
) -> bool {
    let Ok(file_mtime_ns) = read_mtime_ns(source_path) else { return false };
    let Ok(_permit) = engine.acquire_background_decode_permit(cancel) else { return false };
    if engine.clear_fence().current() != start_gen {
        return false;
    }
    let fresh_known_hash = (db_mtime_ns != 0 && mtime_matches(db_mtime_ns, file_mtime_ns))
        .then_some(db_file_hash);
    let Ok(out) = generate_bucket_thumb_core(
        source_path,
        fresh_known_hash,
        engine.cache(),
        Some(engine.index().as_ref()),
        bucket,
        tier,
        display_tier,
        0,
        file_mtime_ns,
        false,
        false,
        Some((engine.clear_fence(), start_gen)),
        cancel,
    ) else {
        return false;
    };
    let Some(byte_size) = out.persisted_bytes else { return false };

    let rec = ThumbCacheRecord {
        asset_id: asset_key.to_string(),
        file_mtime_ns,
        bucket_size: bucket,
        tier,
        thumb_width: out.disk_width,
        thumb_height: out.disk_height,
        is_cropped: out.is_cropped,
        byte_size,
        last_accessed_at: now_ms(),
        source_hash: out.source_hash.clone(),
        color_pipe_ver: COLOR_PIPE_VERSION,
    };
    let persisted = engine
        .clear_fence()
        .run_if_current(start_gen, || {
            if out.reused_existing && out.webp_bytes.is_none() {
                let _ = engine.index().upsert_with_gc_if_present(engine.cache(), &rec);
            } else {
                let _ = engine.index().upsert_with_gc_and_bytes(
                    engine.cache(),
                    &rec,
                    out.webp_bytes.as_deref(),
                );
            }
        })
        .is_some();
    if persisted && !out.reused_existing {
        if let (Some(dir), Some(webp_bytes)) = (sync_dir, out.webp_bytes) {
            engine.schedule_shared_upload_for_pregen(dir, bucket, tier, out.source_hash, webp_bytes);
        }
        return true;
    }
    false
}

fn load_pregen_candidates(db_path: &Path) -> Vec<PregenCandidate> {
    let Ok(db) = Db::open_with_cache_kb(db_path, OpenMode::ReadOnly, 4_000) else {
        return Vec::new();
    };
    let Ok(mut stmt) = db.conn().prepare(
        "SELECT a.id, r.root_path, a.rel_path, a.file_hash, a.mtime_ms
         FROM assets a JOIN library_roots r ON r.id = a.root_id
         WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
         ORDER BY a.imported_at DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![], |r| {
        let root_path: String = r.get(1)?;
        let rel_path: String = r.get(2)?;
        let abs = if rel_path.is_empty() {
            PathBuf::from(root_path)
        } else {
            Path::new(&root_path).join(rel_path.trim_start_matches(['/', '\\']))
        };
        Ok(PregenCandidate {
            asset_id: r.get(0)?,
            source_path: abs,
            file_hash: r.get(3)?,
            mtime_ms: r.get(4)?,
        })
    }) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

fn sleep_cancellable(total: Duration, cancel: &AtomicBool) {
    let mut elapsed = Duration::ZERO;
    while elapsed < total && !cancel.load(Ordering::Relaxed) {
        let chunk = (total - elapsed).min(Duration::from_millis(12));
        std::thread::sleep(chunk);
        elapsed += chunk;
    }
}

fn lower_current_thread_priority() {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn SetThreadPriority(h_thread: *mut std::ffi::c_void, n_priority: i32) -> i32;
        }
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), -1); // THREAD_PRIORITY_BELOW_NORMAL
        }
    }
}
