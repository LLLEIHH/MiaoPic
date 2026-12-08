//! 低占用后台全库/入库缩略图预生成器。
//!
//! 设计要点：
//! - 单线程 + OS 低调度优先级（Windows `THREAD_PRIORITY_BELOW_NORMAL`），总 CPU 占用可控且风扇静音；
//! - 严禁写入内存 `ThumbMemoryLru`（零淘汰视口热图、零额外常驻内存）；
//! - 仅短暂只读打开 `library.db` 摘取候选列表后立刻释放句柄，绝不阻塞退出期 `WAL checkpoint`；
//! - 视口存在高速滚动或前景 High/Medium 队列任务时立即暂避让行，始终共享全局 `DecodeGate`；
//! - 受本地 SSD 配额（85% 安全水位）约束，避免生成 → 淘汰抖动循环；按导入时间倒序优先覆盖最新入库素材。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use rusqlite::params;

use crate::db::{Db, OpenMode};

use super::cache::content_hash_file;
use super::decode;
use super::format::{self, ImageFormat};
use super::hdr::{self, ToneMapOperator};
use super::magick::{self, DEFAULT_TIMEOUT_SECS};
use super::resize;
use super::thumb_db::ThumbCacheRecord;
use super::thumb_engine::{mtime_matches, now_ms, read_mtime_ns, ThumbEngine};
use super::thumb_policy::{
    is_basic_raster, plan_thumb_geometry, quantize_disk_bucket, should_skip_disk_thumb,
    DisplayTier, ThumbTier,
};
use super::thumb_shared::{infer_shared_tier, try_hydrate_from_shared_cache};

/// 后台预生成占本地 SSD 配额的安全上限比例（85%，为浏览期按需解码保留 15% 缓冲防 LRU 抖动）。
pub const PREGEN_QUOTA_RATIO_NUM: u64 = 85;
pub const PREGEN_QUOTA_RATIO_DEN: u64 = 100;

/// 后台缩略图预生成实时状态计数器（线程安全、零锁读取）。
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

/// 后台缩略图预生成统计快照（供 FFI 与设置页/状态徽标展示）。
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

/// 启动单线程低优先级后台缩略图预生成；持有 `Weak<ThumbEngine>` 杜绝循环引用。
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
            run_bg_pregen(
                engine_weak,
                &counters_clone,
                &db_path,
                bucket,
                generation,
                &cancel_clone,
            );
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
    let _guard = ActiveGuard {
        counters,
        generation,
    };

    if cancel.load(Ordering::Relaxed) || !db_path.is_file() {
        return;
    }

    // 短暂只读摘取全部在线资产候选后立刻关闭 library.db，避免长持读事务阻塞 WAL checkpoint
    let candidates = load_pregen_candidates(db_path);
    if candidates.is_empty() || cancel.load(Ordering::Relaxed) {
        return;
    }
    counters
        .total
        .store(candidates.len() as u64, Ordering::Relaxed);

    for cand in &candidates {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(engine) = engine_weak.upgrade() else {
            break;
        };

        let cfg = engine.config_snapshot();
        let tier = cfg.tier;
        let display_tier = cfg.display_tier;
        let sync_dir = cfg.sync_thumbs_dir;
        let quota_bytes = cfg.disk_quota_mb.saturating_mul(1024 * 1024);
        let budget_bytes = quota_bytes
            .saturating_mul(PREGEN_QUOTA_RATIO_NUM)
            / PREGEN_QUOTA_RATIO_DEN;

        let asset_key = format!("asset/{}", cand.asset_id);
        let db_mtime_ns = cand.mtime_ms.saturating_mul(1_000_000);

        // 1) 快速跳过已就绪缩略图（零睡眠、零原图 I/O）
        if let Some(rec) = engine.index().get(&asset_key) {
            let mtime_ok = db_mtime_ns == 0 || mtime_matches(rec.file_mtime_ns, db_mtime_ns);
            if mtime_ok
                && rec.bucket_size >= bucket
                && rec.tier >= tier
                && !rec.source_hash.is_empty()
                && engine
                    .cache()
                    .contains_bucket_thumb(rec.bucket_size, &rec.source_hash)
            {
                counters.done.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        }

        // 2) 检查本地 SSD 85% 安全配额水位，触顶即平稳停止避免 LRU 淘汰抖动
        if budget_bytes > 0 && engine.index().disk_stats().total_bytes >= budget_bytes {
            counters.quota_reached.store(true, Ordering::Release);
            break;
        }

        // 3) 视口高速滚动或存在前景 High/Medium 解码任务时主动让行，保证交互零抢占
        while !cancel.load(Ordering::Relaxed) && engine.should_yield_background() {
            counters.paused.store(true, Ordering::Release);
            sleep_cancellable(Duration::from_millis(70), cancel);
        }
        counters.paused.store(false, Ordering::Release);
        if cancel.load(Ordering::Relaxed) {
            break;
        }

        // 4) 若前景正好在解码同一素材，直接跳过避免重复做功
        if engine.is_asset_inflight(&asset_key) {
            counters.done.fetch_add(1, Ordering::Relaxed);
            continue;
        }

        // 5) 优先复用本机同哈希或 NAS L2.5 共享 WebP（零原图解码）
        if try_index_existing_by_hash(
            &engine,
            &asset_key,
            &cand.file_hash,
            db_mtime_ns,
            bucket,
            tier,
            sync_dir.as_deref(),
        ) {
            counters.done.fetch_add(1, Ordering::Relaxed);
            continue;
        }

        // 6) 受全局 DecodeGate 限流，从原图静默生成磁盘 WebP（绝不写入内存 LRU）
        let t0 = Instant::now();
        let did_heavy_work = generate_one_to_disk(
            &engine,
            &asset_key,
            &cand.source_path,
            bucket,
            tier,
            display_tier,
            sync_dir,
            cancel,
        );
        counters.done.fetch_add(1, Ordering::Relaxed);
        if did_heavy_work {
            counters.generated.fetch_add(1, Ordering::Relaxed);
            // 自适应呼吸间隔：将单核占空比控制在 ~50~65%（多核整机 CPU < 6%），防止风扇起飞与 SSD 持续满载
            let decode_ms = t0.elapsed().as_millis() as u64;
            let pace_ms = decode_ms.clamp(12, 40);
            sleep_cancellable(Duration::from_millis(pace_ms), cancel);
        }
    }
}

fn try_index_existing_by_hash(
    engine: &ThumbEngine,
    asset_key: &str,
    file_hash: &str,
    mtime_ns: i64,
    target_bucket: u32,
    target_tier: ThumbTier,
    sync_dir: Option<&Path>,
) -> bool {
    let hash = file_hash.trim();
    if hash.len() < 8 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }

    if let Some((found_bucket, _path, bytes)) = engine.cache().find_any_thumb(hash) {
        let b = quantize_disk_bucket(found_bucket);
        let inferred = infer_shared_tier(b);
        if b >= target_bucket && inferred >= target_tier {
            let (tw, th) =
                decode::probe_fast_dimensions(ImageFormat::WebP, &bytes).unwrap_or((0, 0));
            let _ = engine.index().upsert(&ThumbCacheRecord {
                asset_id: asset_key.to_string(),
                file_mtime_ns: mtime_ns,
                bucket_size: b,
                tier: inferred,
                thumb_width: tw,
                thumb_height: th,
                is_cropped: false,
                byte_size: bytes.len() as u64,
                last_accessed_at: now_ms(),
                source_hash: hash.to_string(),
            });
            return true;
        }
    }

    if let Some(dir) = sync_dir {
        if let Some(hydrated) = try_hydrate_from_shared_cache(engine.cache(), dir, hash) {
            if hydrated.bucket >= target_bucket && hydrated.tier >= target_tier {
                let (tw, th) =
                    decode::probe_fast_dimensions(ImageFormat::WebP, &hydrated.webp_bytes)
                        .unwrap_or((0, 0));
                let _ = engine.index().upsert(&ThumbCacheRecord {
                    asset_id: asset_key.to_string(),
                    file_mtime_ns: mtime_ns,
                    bucket_size: hydrated.bucket,
                    tier: hydrated.tier,
                    thumb_width: tw,
                    thumb_height: th,
                    is_cropped: false,
                    byte_size: hydrated.webp_bytes.len() as u64,
                    last_accessed_at: now_ms(),
                    source_hash: hash.to_string(),
                });
                engine
                    .shared_counters()
                    .nas_hydrated
                    .fetch_add(1, Ordering::Relaxed);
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
    bucket: u32,
    tier: ThumbTier,
    display_tier: DisplayTier,
    sync_dir: Option<PathBuf>,
    cancel: &AtomicBool,
) -> bool {
    let Ok(file_mtime_ns) = read_mtime_ns(source_path) else {
        return false;
    };

    let Ok(_permit) = engine.acquire_decode_permit(cancel) else {
        return false;
    };
    if cancel.load(Ordering::Relaxed) {
        return false;
    }

    let Ok((source_hash, file_size, probe_buf)) =
        content_hash_file(source_path, format::MAGIC_PROBE_LEN)
    else {
        return false;
    };
    if file_size == 0 || cancel.load(Ordering::Relaxed) {
        return false;
    }

    let ext = source_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let probe = probe_buf.as_slice();

    // 同内容哈希若本地已有现成 WebP 桶文件，仅登记索引即可，零解码与零整文件读盘开销
    if let Some(existing_webp) = engine.cache().read_bucket_thumb(bucket, &source_hash) {
        let (tw, th) =
            decode::probe_fast_dimensions(ImageFormat::WebP, &existing_webp).unwrap_or((0, 0));
        let _ = engine.index().upsert_with_gc(
            engine.cache(),
            &ThumbCacheRecord {
                asset_id: asset_key.to_string(),
                file_mtime_ns,
                bucket_size: bucket,
                tier,
                thumb_width: tw,
                thumb_height: th,
                is_cropped: false,
                byte_size: existing_webp.len() as u64,
                last_accessed_at: now_ms(),
                source_hash,
            },
        );
        return false;
    }

    let fmt = match format::detect_format(source_path, probe) {
        Ok(f) => f,
        Err(_) => {
            if format::is_tier2_ext(&ext) {
                return persist_tier2_to_disk(
                    engine,
                    asset_key,
                    source_path,
                    &ext,
                    &source_hash,
                    bucket,
                    tier,
                    file_mtime_ns,
                    sync_dir,
                    cancel,
                );
            }
            return false;
        }
    };

    if cancel.load(Ordering::Relaxed) {
        return false;
    }

    // PSD 真流式解码：直接传 BufReader<File> 给 psd::decode_reader，seek 跳过图层区，零整文件读入
    if fmt == ImageFormat::PsdRgb8 {
        match super::psd::decode_file(source_path) {
            Ok(psd_out) => {
                return encode_and_persist_disk(
                    engine,
                    asset_key,
                    psd_out.image,
                    None,
                    source_hash,
                    bucket,
                    tier,
                    file_mtime_ns,
                    sync_dir,
                    cancel,
                );
            }
            Err(_) => {
                if magick::current_sidecar().is_some() {
                    return persist_tier2_to_disk(
                        engine,
                        asset_key,
                        source_path,
                        &ext,
                        &source_hash,
                        bucket,
                        tier,
                        file_mtime_ns,
                        sync_dir,
                        cancel,
                    );
                }
                return false;
            }
        }
    }

    let Ok(bytes) = std::fs::read(source_path) else {
        return false;
    };
    if bytes.is_empty() || cancel.load(Ordering::Relaxed) {
        return false;
    }

    let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
    let is_hdr = hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr());

    // 小尺寸常规位图走直通策略，无需落盘 WebP
    if is_basic_raster(fmt) && !is_hdr {
        if let Some((pw, ph)) = decode::probe_fast_dimensions(fmt, &bytes) {
            if should_skip_disk_thumb(fmt, pw, ph, file_size, false, display_tier) {
                return false;
            }
        }
    }

    let svg_hint = if fmt.is_vector() { Some(bucket) } else { None };
    let decoded_res = decode::decode_raw_with_icc(fmt, &bytes, tier, svg_hint);
    let (decoded, deferred_icc) = match decoded_res {
        Ok((dec, _nw, _nh, icc)) => (dec, icc),
        Err(_) => {
            if let Some(sidecar) = magick::current_sidecar() {
                if is_hdr {
                    if let Ok(hdr_img) = super::router_hdr::decode_tier2_pfm_image_cancellable(
                        &sidecar,
                        source_path,
                        fmt,
                        &ext,
                        &bytes,
                        bucket,
                        fmt == ImageFormat::CameraRaw,
                        Some(cancel),
                    ) {
                        let op = if tier.is_quality() {
                            ToneMapOperator::Auto
                        } else {
                            ToneMapOperator::FastReinhard
                        };
                        if let Ok(sdr) = hdr_img.to_srgb_rgba8(op, 0.0) {
                            drop(bytes);
                            return encode_and_persist_disk(
                                engine,
                                asset_key,
                                sdr,
                                None,
                                source_hash,
                                bucket,
                                tier,
                                file_mtime_ns,
                                sync_dir,
                                cancel,
                            );
                        }
                    }
                }
                drop(bytes);
                return persist_tier2_to_disk(
                    engine,
                    asset_key,
                    source_path,
                    &ext,
                    &source_hash,
                    bucket,
                    tier,
                    file_mtime_ns,
                    sync_dir,
                    cancel,
                );
            }
            return false;
        }
    };
    drop(bytes);

    encode_and_persist_disk(
        engine,
        asset_key,
        decoded,
        deferred_icc,
        source_hash,
        bucket,
        tier,
        file_mtime_ns,
        sync_dir,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn encode_and_persist_disk(
    engine: &Arc<ThumbEngine>,
    asset_key: &str,
    decoded: decode::DecodedImage,
    deferred_icc: Option<Vec<u8>>,
    source_hash: String,
    bucket: u32,
    tier: ThumbTier,
    file_mtime_ns: i64,
    sync_dir: Option<PathBuf>,
    cancel: &AtomicBool,
) -> bool {
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let plan = plan_thumb_geometry(decoded.width, decoded.height, bucket, tier);
    let Ok(mut resized) = resize::resize_for_thumb(&decoded, &plan, tier) else {
        return false;
    };
    drop(decoded);

    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    if tier.is_quality() {
        if let Some(icc_bytes) = deferred_icc {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut resized.rgba, &icc_bytes);
        }
    }

    let (disk_w, disk_h) = (resized.width, resized.height);
    let webp_bytes = resize::encode_webp_with_config(&resized, tier.webp_config());
    drop(resized);
    if webp_bytes.is_empty() || cancel.load(Ordering::Relaxed) {
        return false;
    }

    let byte_size = webp_bytes.len() as u64;
    if engine
        .cache()
        .write_bucket_thumb(bucket, &source_hash, &webp_bytes, true)
        .is_err()
    {
        return false;
    }

    let _ = engine.index().upsert_with_gc(
        engine.cache(),
        &ThumbCacheRecord {
            asset_id: asset_key.to_string(),
            file_mtime_ns,
            bucket_size: bucket,
            tier,
            thumb_width: disk_w,
            thumb_height: disk_h,
            is_cropped: plan.is_cropped,
            byte_size,
            last_accessed_at: now_ms(),
            source_hash: source_hash.clone(),
        },
    );
    if let Some(dir) = sync_dir {
        engine.schedule_shared_upload_for_pregen(dir, bucket, tier, source_hash, webp_bytes);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn persist_tier2_to_disk(
    engine: &Arc<ThumbEngine>,
    asset_key: &str,
    source_path: &Path,
    ext: &str,
    source_hash: &str,
    bucket: u32,
    tier: ThumbTier,
    file_mtime_ns: i64,
    sync_dir: Option<PathBuf>,
    cancel: &AtomicBool,
) -> bool {
    let Some(sidecar) = magick::current_sidecar() else {
        return false;
    };
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(target_path) = engine.cache().bucket_thumb_path(bucket, source_hash) else {
        return false;
    };
    if sidecar
        .generate_webp_blocking_cancellable(
            source_path,
            ext,
            &target_path,
            bucket,
            DEFAULT_TIMEOUT_SECS,
            Some(cancel),
        )
        .is_err()
    {
        return false;
    }
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(webp_bytes) = std::fs::read(&target_path) else {
        return false;
    };
    let (tw, th) =
        decode::probe_fast_dimensions(ImageFormat::WebP, &webp_bytes).unwrap_or((0, 0));
    let _ = engine.index().upsert_with_gc(
        engine.cache(),
        &ThumbCacheRecord {
            asset_id: asset_key.to_string(),
            file_mtime_ns,
            bucket_size: bucket,
            tier,
            thumb_width: tw,
            thumb_height: th,
            is_cropped: false,
            byte_size: webp_bytes.len() as u64,
            last_accessed_at: now_ms(),
            source_hash: source_hash.to_string(),
        },
    );
    if let Some(dir) = sync_dir {
        engine.schedule_shared_upload_for_pregen(
            dir,
            bucket,
            tier,
            source_hash.to_string(),
            webp_bytes,
        );
    }
    true
}

fn load_pregen_candidates(db_path: &Path) -> Vec<PregenCandidate> {
    // 一次性只读快照使用 4 MB 小缓存，读完即释放不进入连接池，避免后台线程占满 64 MB 页缓存
    let Ok(db) = Db::open_with_cache_kb(db_path, OpenMode::ReadOnly, 4_000) else {
        return Vec::new();
    };
    let Ok(mut stmt) = db.conn().prepare(
        "SELECT a.id, r.root_path, a.rel_path, a.file_hash, a.mtime_ms
         FROM assets a
         JOIN library_roots r ON r.id = a.root_id
         WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
         ORDER BY a.imported_at DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![], |r| {
        let id: String = r.get(0)?;
        let root_path: String = r.get(1)?;
        let rel_path: String = r.get(2)?;
        let file_hash: String = r.get(3)?;
        let mtime_ms: i64 = r.get(4)?;
        let abs = if rel_path.is_empty() {
            PathBuf::from(root_path)
        } else {
            Path::new(&root_path).join(rel_path.trim_start_matches(['/', '\\']))
        };
        Ok(PregenCandidate {
            asset_id: id,
            source_path: abs,
            file_hash,
            mtime_ms,
        })
    }) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

fn sleep_cancellable(total: Duration, cancel: &AtomicBool) {
    let step = Duration::from_millis(12);
    let mut elapsed = Duration::ZERO;
    while elapsed < total && !cancel.load(Ordering::Relaxed) {
        let rem = total.saturating_sub(elapsed);
        let chunk = rem.min(step);
        std::thread::sleep(chunk);
        elapsed += chunk;
    }
}

/// 将当前后台预生成线程降级为 OS 低调度优先级，确保绝不抢占 Qt UI 与前景视口解码。
fn lower_current_thread_priority() {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn SetThreadPriority(h_thread: *mut std::ffi::c_void, n_priority: i32) -> i32;
        }
        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}
