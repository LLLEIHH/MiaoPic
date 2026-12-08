//! 缩略图系统总控引擎：内存 LRU + SQLite `thumb_cache` + 多级 LIFO 调度 + 后台懒升级 + 磁盘配额清理。
//!
//! 对齐 `docs/qt_6_quick_rust-缩略图方案.md` 全链路设计：
//! 1. **即时内存命中**：`try_memory_hit` 0ms 返回预乘 Alpha `Arc<[u8]>`（零拷贝移交 `QImage`）；
//! 2. **SQLite 元数据判定**：避免海量 `stat()`，命中旧档位/小像素桶时立刻回传占位图并投递低优懒升级；
//! 3. **档位切换零清空**：`reconfigure` 仅动态调整内存 LRU 上限与策略，严禁清空既有磁盘/内存缓存；
//! 4. **多级 LIFO 调度**：高优视口 LIFO / 中优 overscan FIFO / 低优限速懒升级，3 处原子取消检查点；
//! 5. **磁盘配额自动淘汰**：按 `last_accessed_at`（优先清理历史低档位/旧桶）后台清理超限 WebP。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::{Condvar, Mutex, RwLock};

use crate::error::{MiaoError, MiaoResult};

use super::cache::CacheStore;
use super::thumb_db::{EvictReport, ThumbCacheIndex, ThumbCacheRecord, ThumbDiskStats};
use super::thumb_generate::{
    check_cancelled, decode_cached_webp_to_pixels, generate_lod_pixels, generate_thumb_pixels,
};
use super::thumb_lru::{CachedThumbPixels, ThumbMemKey, ThumbMemoryLru, ThumbMemoryStats};
use super::thumb_policy::{
    detect_system_memory_bytes, init_global_rayon_pool, quantize_disk_bucket,
    recommended_worker_threads, DisplayTier, ThumbTier,
};
use super::thumb_pregen::{spawn_bg_pregen, BgPregenCounters, BgPregenStats};
use super::thumb_scheduler::{SchedulerStats, ThumbPriority, ThumbScheduler};
use super::thumb_shared::{
    infer_shared_tier, spawn_nas_prewarm, try_hydrate_from_shared_cache,
    write_shared_thumb_if_better, SharedCacheCounters, SharedCacheStats,
};

/// 默认本地 SSD 缩略图磁盘配额（4 GB，§6.3）。
pub const DEFAULT_DISK_QUOTA_MB: u64 = 4096;

/// 缩略图请求规格。
#[derive(Debug, Clone)]
pub struct ThumbRequest {
    pub asset_id: String,
    pub source_path: PathBuf,
    /// 可选已知原图 BLAKE3 哈希（NAS 协作模式下可直接按哈希命中 L2.5 共享 WebP，完全免读原图）
    pub known_file_hash: Option<String>,
    /// 目标离散像素桶（自动向上吸附到 384 / 512 / 768 / 1024）
    pub bucket: u32,
    pub tier: ThumbTier,
    pub display_tier: DisplayTier,
    pub priority: ThumbPriority,
    /// `0` = 常规缩略图；`> 0` = 质量档静止高清 LOD 目标物理长边
    pub lod_max_edge: u32,
    /// 可选 QML 量化 `sourceSize`（如 256px 胶片条）
    pub requested_edge: u32,
    /// 若为 `true`（高速滚动/拖拽滑块期），仅允许读取内存 LRU 或本机 SSD 已有 WebP 缓存，绝不读取原图重型解码
    pub cache_only: bool,
}

/// 缩略图解析输出（含零拷贝预乘 Alpha `Arc<[u8]>` 与懒升级标记）。
#[derive(Debug, Clone)]
pub struct ThumbResolveOutput {
    pub pixels: Arc<CachedThumbPixels>,
    pub from_cache: bool,
    /// 若为 `true`，表示本次立刻返回了低规格占位图，后台低优队列已投递懒升级任务
    pub upgrade_pending: bool,
}

/// 后台懒升级完成通知事件（用于精准递增单张卡片 `v={revision}` 触发无感热替换）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbUpgradeEvent {
    pub asset_id: String,
    pub bucket: u32,
    pub tier: ThumbTier,
    pub thumb_width: u32,
    pub thumb_height: u32,
    pub is_cropped: bool,
}

/// 引擎运行时配置（可热更新，不重建引擎、不清空缓存）。
#[derive(Debug, Clone)]
pub struct ThumbEngineConfig {
    pub tier: ThumbTier,
    pub display_tier: DisplayTier,
    /// 显示器最大 DPR（决定 4K HiDPI 质量档基准桶为 768 还是 1024；默认 1.5）
    pub max_dpr: f32,
    pub disk_quota_mb: u64,
    /// 可选跨设备同步缩略图目标目录（默认 `None`，仅存放于本地 SSD）
    pub sync_thumbs_dir: Option<PathBuf>,
}

impl Default for ThumbEngineConfig {
    fn default() -> Self {
        Self {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            max_dpr: 1.5,
            disk_quota_mb: DEFAULT_DISK_QUOTA_MB,
            sync_thumbs_dir: None,
        }
    }
}

/// 缩略图引擎全景统计（供设置页与诊断面板展示）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThumbEngineStats {
    pub disk: ThumbDiskStats,
    pub disk_quota_mb: u64,
    pub memory: ThumbMemoryStats,
    pub scheduler: SchedulerStats,
    pub shared: SharedCacheStats,
    pub pregen: BgPregenStats,
    pub tier: ThumbTier,
    pub display_tier: DisplayTier,
}

pub type UpgradeListener = Arc<dyn Fn(ThumbUpgradeEvent) + Send + Sync + 'static>;

type PrewarmHandleSlot = (Arc<AtomicBool>, std::thread::JoinHandle<()>);

/// 重型原图解码并发闸门（最多允许 2 个线程同时把完整大图解码进堆内存，杜绝 16 核并发吃爆 2GB+ 瞬时堆峰；
/// 已命中的磁盘 WebP 缓存完全不受限，仍以全池并发秒出）。
struct DecodeGate {
    active: Mutex<usize>,
    cv: Condvar,
    max_permits: usize,
}

pub(crate) struct DecodePermit<'a> {
    gate: &'a DecodeGate,
}

impl Drop for DecodePermit<'_> {
    fn drop(&mut self) {
        let mut active = self.gate.active.lock();
        *active = active.saturating_sub(1);
        self.gate.cv.notify_one();
    }
}

impl DecodeGate {
    fn new(max_permits: usize) -> Self {
        Self {
            active: Mutex::new(0),
            cv: Condvar::new(),
            max_permits: max_permits.max(1),
        }
    }

    fn acquire(&self, cancel: &AtomicBool) -> MiaoResult<DecodePermit<'_>> {
        let mut active = self.active.lock();
        loop {
            check_cancelled(cancel)?;
            if *active < self.max_permits {
                *active += 1;
                return Ok(DecodePermit { gate: self });
            }
            self.cv.wait_for(&mut active, Duration::from_millis(15));
        }
    }
}

/// 常规缩略图 Singleflight 在途合流状态：防止同键并发重复解码。
struct InflightResolve {
    done: Mutex<Option<Result<ThumbResolveOutput, bool>>>,
    cv: Condvar,
}

impl InflightResolve {
    fn new() -> Self {
        Self {
            done: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    fn finish(&self, outcome: Result<ThumbResolveOutput, bool>) {
        let mut guard = self.done.lock();
        *guard = Some(outcome);
        self.cv.notify_all();
    }

    fn wait(&self, cancel: &AtomicBool) -> MiaoResult<Option<ThumbResolveOutput>> {
        let mut guard = self.done.lock();
        loop {
            if let Some(ref res) = *guard {
                return match res {
                    Ok(out) => Ok(Some(out.clone())),
                    Err(_) => Ok(None),
                };
            }
            check_cancelled(cancel)?;
            self.cv.wait_for(&mut guard, Duration::from_millis(15));
        }
    }
}

struct InflightResolveGuard<'a> {
    map: &'a Mutex<HashMap<ThumbMemKey, Arc<InflightResolve>>>,
    key: ThumbMemKey,
    slot: Arc<InflightResolve>,
    finished: bool,
}

impl InflightResolveGuard<'_> {
    fn complete(mut self, res: &MiaoResult<ThumbResolveOutput>) {
        let outcome = match res {
            Ok(out) => Ok(out.clone()),
            Err(_) => Err(true),
        };
        self.slot.finish(outcome);
        self.map.lock().remove(&self.key);
        self.finished = true;
    }
}

impl Drop for InflightResolveGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.slot.finish(Err(true));
            self.map.lock().remove(&self.key);
        }
    }
}

/// 高性能异步缩略图引擎。
pub struct ThumbEngine {
    cache: CacheStore,
    index: Arc<ThumbCacheIndex>,
    lru: ThumbMemoryLru,
    scheduler: ThumbScheduler,
    config: RwLock<ThumbEngineConfig>,
    system_ram_bytes: u64,
    decode_gate: DecodeGate,
    inflight_resolves: Mutex<HashMap<ThumbMemKey, Arc<InflightResolve>>>,
    inflight_upgrades: Mutex<HashSet<(String, u32, ThumbTier)>>,
    inflight_uploads: Mutex<HashSet<(String, u32, ThumbTier)>>,
    shared_counters: Arc<SharedCacheCounters>,
    bg_pregen_counters: Arc<BgPregenCounters>,
    fast_scrolling: AtomicBool,
    observed_active_bucket: AtomicU32,
    prewarm_slot: Mutex<Option<PrewarmHandleSlot>>,
    bg_pregen_slot: Mutex<Option<PrewarmHandleSlot>>,
    retired_prewarms: Mutex<Vec<std::thread::JoinHandle<()>>>,
    evict_scheduled: AtomicBool,
    upgrade_listener: RwLock<Option<UpgradeListener>>,
}

struct HashSetGuard<'a, K: Eq + std::hash::Hash> {
    set: &'a Mutex<HashSet<K>>,
    key: Option<K>,
}
impl<K: Eq + std::hash::Hash> Drop for HashSetGuard<'_, K> {
    fn drop(&mut self) {
        if let Some(k) = self.key.take() {
            self.set.lock().remove(&k);
        }
    }
}

struct AtomicFlagGuard<'a>(&'a AtomicBool);
impl Drop for AtomicFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct PanicSafeCallback<F: FnOnce(u64, MiaoResult<ThumbResolveOutput>)> {
    task_id: u64,
    cb: Option<F>,
}
impl<F: FnOnce(u64, MiaoResult<ThumbResolveOutput>)> PanicSafeCallback<F> {
    fn invoke(mut self, res: MiaoResult<ThumbResolveOutput>) {
        if let Some(cb) = self.cb.take() {
            cb(self.task_id, res);
        }
    }
}
impl<F: FnOnce(u64, MiaoResult<ThumbResolveOutput>)> Drop for PanicSafeCallback<F> {
    fn drop(&mut self) {
        if let Some(cb) = self.cb.take() {
            cb(
                self.task_id,
                Err(MiaoError::Unknown("缩略图工作线程内部异常中断".into())),
            );
        }
    }
}

impl std::fmt::Debug for ThumbEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbEngine")
            .field("cache_root", &self.cache.root())
            .field("stats", &self.stats())
            .finish()
    }
}

impl ThumbEngine {
    /// 在本地 SSD 缓存根目录创建缩略图引擎（自动按 `clamp(N_CPU/2, 2, 6)` 留白建池，并收敛全局 Rayon 线程数）。
    pub fn new(cache_root: impl Into<PathBuf>, config: ThumbEngineConfig) -> MiaoResult<Arc<Self>> {
        let _ = init_global_rayon_pool();
        let root = cache_root.into();
        let cache = CacheStore::new(&root);
        let index = Arc::new(ThumbCacheIndex::open(&root)?);
        let ram = detect_system_memory_bytes();
        let budget = config.tier.memory_budget_bytes(ram);
        let workers = recommended_worker_threads();

        Ok(Arc::new(Self {
            cache,
            index,
            lru: ThumbMemoryLru::new(budget),
            scheduler: ThumbScheduler::new(workers),
            config: RwLock::new(config),
            system_ram_bytes: ram,
            decode_gate: DecodeGate::new(2),
            inflight_resolves: Mutex::new(HashMap::with_capacity(64)),
            inflight_upgrades: Mutex::new(HashSet::new()),
            inflight_uploads: Mutex::new(HashSet::new()),
            shared_counters: Arc::new(SharedCacheCounters::default()),
            bg_pregen_counters: Arc::new(BgPregenCounters::default()),
            fast_scrolling: AtomicBool::new(false),
            observed_active_bucket: AtomicU32::new(0),
            prewarm_slot: Mutex::new(None),
            bg_pregen_slot: Mutex::new(None),
            retired_prewarms: Mutex::new(Vec::new()),
            evict_scheduled: AtomicBool::new(false),
            upgrade_listener: RwLock::new(None),
        }))
    }

    pub fn cache_root(&self) -> &Path {
        self.cache.root()
    }

    /// 通知引擎画廊是否处于高速滚动/拖拽滑块状态（后台预生成与低优懒升级将立即让行暂停）。
    pub fn set_fast_scrolling(&self, active: bool) {
        self.fast_scrolling.store(active, Ordering::Relaxed);
        self.scheduler.set_low_paused(active);
    }

    pub(crate) fn cache(&self) -> &CacheStore {
        &self.cache
    }

    pub(crate) fn index(&self) -> &Arc<ThumbCacheIndex> {
        &self.index
    }

    pub(crate) fn shared_counters(&self) -> &Arc<SharedCacheCounters> {
        &self.shared_counters
    }

    pub(crate) fn config_snapshot(&self) -> ThumbEngineConfig {
        self.config.read().clone()
    }

    /// 返回当前生效的活跃离散像素桶（结合显示器 `max_dpr` 与实际观测到的请求桶）。
    pub(crate) fn active_bucket(&self) -> u32 {
        let cfg = self.config.read();
        let dpr = if cfg.max_dpr.is_finite() && cfg.max_dpr > 0.0 {
            cfg.max_dpr
        } else {
            1.5
        };
        let base_bucket = cfg.display_tier.base_bucket(cfg.tier, dpr);
        self.observed_active_bucket
            .load(Ordering::Relaxed)
            .max(base_bucket)
    }

    pub(crate) fn should_yield_background(&self) -> bool {
        self.fast_scrolling.load(Ordering::Relaxed) || self.scheduler.has_foreground_work()
    }

    pub(crate) fn is_asset_inflight(&self, asset_id: &str) -> bool {
        let map = self.inflight_resolves.lock();
        map.keys().any(|k| k.asset_id == asset_id)
    }

    pub(crate) fn acquire_decode_permit(
        &self,
        cancel: &AtomicBool,
    ) -> MiaoResult<DecodePermit<'_>> {
        self.decode_gate.acquire(cancel)
    }

    pub(crate) fn schedule_shared_upload_for_pregen(
        self: &Arc<Self>,
        sync_dir: PathBuf,
        bucket: u32,
        tier: ThumbTier,
        source_hash: String,
        webp_bytes: Vec<u8>,
    ) {
        self.schedule_shared_upload(sync_dir, bucket, tier, source_hash, webp_bytes, false);
    }

    /// 热更新档位 / 显示档位 / 磁盘配额 / 同步目录（严禁清空既有磁盘与内存缓存，§3.2；非阻塞取消旧预热）。
    pub fn reconfigure(&self, next: ThumbEngineConfig) {
        let budget = next.tier.memory_budget_bytes(self.system_ram_bytes);
        let (sync_changed, bucket_policy_changed) = {
            let mut guard = self.config.write();
            let sync_changed = guard.sync_thumbs_dir != next.sync_thumbs_dir;
            let bucket_changed = guard.tier != next.tier
                || guard.display_tier != next.display_tier
                || (guard.max_dpr - next.max_dpr).abs() > 1e-3;
            *guard = next;
            (sync_changed, bucket_changed)
        };
        if bucket_policy_changed {
            self.observed_active_bucket.store(0, Ordering::Relaxed);
        }
        if sync_changed {
            self.cancel_nas_prewarm();
        }
        self.lru.set_max_bytes(budget);
    }

    /// 注册后台懒升级完成监听器（供 FFI 推送 `thumb:upgraded` 事件至 Qt）。
    pub fn set_upgrade_listener(&self, listener: Option<UpgradeListener>) {
        *self.upgrade_listener.write() = listener;
    }

    /// 0ms 纯内存同步探测 Rust 内存 LRU（零文件系统 stat()，严禁阻塞 Qt GUI 主线程）。
    ///
    /// 切到性能档时可直接零拷贝复用内存中已有的同桶高质量档缓冲，避免冗余重复解码。
    pub fn try_memory_hit(&self, req: &ThumbRequest) -> Option<ThumbResolveOutput> {
        let bucket = quantize_disk_bucket(req.bucket);
        let key = ThumbMemKey {
            asset_id: req.asset_id.clone(),
            bucket,
            tier: req.tier,
            lod_edge: req.lod_max_edge,
            requested_edge: req.requested_edge,
        };
        if let Some(pixels) = self.lru.get(&key) {
            return Some(ThumbResolveOutput {
                pixels,
                from_cache: true,
                upgrade_pending: false,
            });
        }
        if req.tier == ThumbTier::Speed && req.lod_max_edge == 0 {
            let quality_key = ThumbMemKey {
                tier: ThumbTier::Quality,
                ..key
            };
            if let Some(pixels) = self.lru.get(&quality_key) {
                return Some(ThumbResolveOutput {
                    pixels,
                    from_cache: true,
                    upgrade_pending: false,
                });
            }
        }
        None
    }

    /// 向多级 LIFO 调度器投递异步解码请求，返回可传给 [`Self::cancel`] 的任务 ID。
    pub fn submit_async<F>(self: &Arc<Self>, req: ThumbRequest, on_done: F) -> u64
    where
        F: FnOnce(MiaoResult<ThumbResolveOutput>) + Send + 'static,
    {
        self.submit_async_with_id(req, move |_tid, res| on_done(res))
    }

    /// 向多级 LIFO 调度器投递异步解码请求并在回调中回传精确 `task_id`（panic 安全，零竞态）。
    pub fn submit_async_with_id<F>(self: &Arc<Self>, req: ThumbRequest, on_done: F) -> u64
    where
        F: FnOnce(u64, MiaoResult<ThumbResolveOutput>) + Send + 'static,
    {
        let engine = Arc::clone(self);
        let priority = req.priority;
        self.scheduler.submit(priority, move |task_id, cancel| {
            let guard = PanicSafeCallback {
                task_id,
                cb: Some(on_done),
            };
            let res = engine.resolve_blocking(&req, cancel);
            guard.invoke(res);
        })
    }

    /// 启动首屏零额外内存预热：在 QML 完成首屏布局挂载前的数十毫秒空窗内，
    /// 仅把本机 SSD 已有 WebP 缓存的前至多 24 张缩略图并发解码进既有有界 `ThumbMemoryLru`（不扩大内存上限、不读原图、不占 `DecodeGate`）。
    ///
    /// 按倒序投递至 `High (LIFO)` 队列，确保栈顶优先弹出第 0、1、2… 张首屏顶部卡片；
    /// 若 QML 挂载时该卡片正在预热中，由 `inflight_resolves` Singleflight 自动合流，零重复解码。
    pub fn prewarm_cached_batch(
        self: &Arc<Self>,
        items: Vec<(String, Option<String>)>,
        bucket: u32,
        tier: ThumbTier,
        display_tier: DisplayTier,
    ) -> usize {
        const MAX_STARTUP_PREWARM: usize = 24;
        let bucket = quantize_disk_bucket(bucket);
        let capped: Vec<(String, Option<String>)> = items
            .into_iter()
            .filter(|(id, _)| !id.trim().is_empty())
            .take(MAX_STARTUP_PREWARM)
            .collect();
        if capped.is_empty() {
            return 0;
        }
        let mut submitted = 0usize;
        for (asset_id, known_file_hash) in capped.into_iter().rev() {
            let req = ThumbRequest {
                asset_id,
                source_path: PathBuf::new(),
                known_file_hash,
                bucket,
                tier,
                display_tier,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: true,
            };
            if self.try_memory_hit(&req).is_some() {
                continue;
            }
            let engine = Arc::clone(self);
            self.scheduler.submit(ThumbPriority::High, move |_tid, cancel| {
                let _ = engine.resolve_blocking(&req, cancel);
            });
            submitted += 1;
        }
        submitted
    }

    /// 立即置位指定任务的原子取消令牌（在出队 / 解码前 / 缩放前 3 个检查点生效）。
    pub fn cancel(&self, task_id: u64) -> bool {
        self.scheduler.cancel(task_id)
    }

    /// 在当前工作线程同步执行完整缩略图解析管线（Singleflight 同键去重 + 原图解码并发闸门 + 3 处取消检查点）。
    pub fn resolve_blocking(
        self: &Arc<Self>,
        req: &ThumbRequest,
        cancel: &AtomicBool,
    ) -> MiaoResult<ThumbResolveOutput> {
        check_cancelled(cancel)?;

        let bucket = quantize_disk_bucket(req.bucket);
        let mem_key = ThumbMemKey {
            asset_id: req.asset_id.clone(),
            bucket,
            tier: req.tier,
            lod_edge: req.lod_max_edge,
            requested_edge: req.requested_edge,
        };

        // Singleflight 并发合流：同键已有在途任务时直接等待其结果，避免多线程重复解码同一张图
        loop {
            check_cancelled(cancel)?;
            let existing = {
                let mut map = self.inflight_resolves.lock();
                if let Some(slot) = map.get(&mem_key) {
                    Some(Arc::clone(slot))
                } else {
                    let slot = Arc::new(InflightResolve::new());
                    map.insert(mem_key.clone(), Arc::clone(&slot));
                    let guard = InflightResolveGuard {
                        map: &self.inflight_resolves,
                        key: mem_key.clone(),
                        slot,
                        finished: false,
                    };
                    drop(map);
                    let res = self.resolve_blocking_inner(req, bucket, &mem_key, cancel);
                    guard.complete(&res);
                    return res;
                }
            };
            if let Some(slot) = existing {
                if let Some(out) = slot.wait(cancel)? {
                    return Ok(out);
                }
                // 领头任务被取消或异常中止，当前未取消的等待者重新竞争领头
            }
        }
    }

    fn resolve_blocking_inner(
        self: &Arc<Self>,
        req: &ThumbRequest,
        bucket: u32,
        mem_key: &ThumbMemKey,
        cancel: &AtomicBool,
    ) -> MiaoResult<ThumbResolveOutput> {
        // 极速缓存只读路径（高速滚动/拖拽滑块专用）：零原文件 stat、零原图重型解码、零 NAS 网络 I/O，
        // 若内存 LRU 或本机 SSD 已预生成 WebP 则 ~1ms 出图，未命中立刻取消延后至停驻后解码。
        if req.cache_only {
            return self.resolve_cache_only(req, bucket, mem_key, cancel);
        }

        let (cfg_tier, sync_dir) = {
            let cfg = self.config.read();
            (cfg.tier, cfg.sync_thumbs_dir.clone())
        };
        if req.lod_max_edge == 0 && req.tier == cfg_tier {
            self.observed_active_bucket
                .fetch_max(bucket, Ordering::Relaxed);
        }

        // NAS 共享库或 UNC 网络路径下，L1 内存 / L2 SQLite / L2.5 共享缓存命中完全免除远程 SMB stat()；
        // 仅在真正需要读原图解码（LOD / 缓存未命中）时才访问源文件元数据。
        let skip_eager_stat = sync_dir.is_some() || is_unc_path(&req.source_path);
        let mut lazy_mtime = LazyMtime::new(&req.source_path);

        // 1) 先查 L1 内存 LRU（绝不在查缓存前无条件 stat 源文件）
        if let Some(hit) = self.try_memory_hit(req) {
            if skip_eager_stat || hit.pixels.file_mtime_ns == 0 {
                return Ok(hit);
            }
            if let Some(cur_mtime) = lazy_mtime.peek_ok() {
                if !mtime_matches(hit.pixels.file_mtime_ns, cur_mtime) {
                    self.lru.invalidate_asset(&req.asset_id);
                } else {
                    return Ok(hit);
                }
            } else {
                // 原卷暂时离线时允许直接返回内存中已有缩略图
                return Ok(hit);
            }
        }

        // 路径 A：质量档静止高清 LOD 降采样（受重型原图解码闸门限流，不落盘、仅入内存 LRU）
        if req.lod_max_edge > 0 {
            let file_mtime_ns = lazy_mtime.require_or_classify()?;
            let _permit = self.decode_gate.acquire(cancel)?;
            let pixels = generate_lod_pixels(
                &req.source_path,
                req.lod_max_edge,
                bucket,
                file_mtime_ns,
                cancel,
            )?;
            self.lru.insert(mem_key.clone(), Arc::clone(&pixels));
            return Ok(ThumbResolveOutput {
                pixels,
                from_cache: false,
                upgrade_pending: false,
            });
        }

        // 路径 B：先查 L2 SQLite `thumb_cache` 元数据再按本地/NAS 策略校验 mtime（NAS/UNC 命中零 stat）
        let now = now_ms();
        let mut stale_local_record = false;
        if let Some(rec) = self.index.get(&req.asset_id) {
            let (mtime_ok, effective_mtime, source_online) = if skip_eager_stat {
                (true, rec.file_mtime_ns, true)
            } else {
                match lazy_mtime.peek_ok() {
                    Some(cur_mtime) => (mtime_matches(rec.file_mtime_ns, cur_mtime), cur_mtime, true),
                    None => (true, rec.file_mtime_ns, false), // 原文件不可达时优先兜底展示本机 SSD 缩略图
                }
            };
            if mtime_ok && !rec.source_hash.is_empty() {
                let exact_or_higher = rec.bucket_size >= bucket && rec.tier >= req.tier;
                if let Some(webp_bytes) = self.cache.read_bucket_thumb(rec.bucket_size, &rec.source_hash) {
                    if let Ok(cache_path) = self.cache.bucket_thumb_path(rec.bucket_size, &rec.source_hash) {
                        if let Ok(pixels) = decode_cached_webp_to_pixels(
                            &webp_bytes,
                            cache_path,
                            rec.source_hash.clone(),
                            rec.bucket_size,
                            rec.tier,
                            rec.is_cropped,
                            req.requested_edge,
                            effective_mtime,
                            cancel,
                        ) {
                            self.index.touch_accessed(&req.asset_id, now);
                            if exact_or_higher || !source_online {
                                self.lru.insert(mem_key.clone(), Arc::clone(&pixels));
                                return Ok(ThumbResolveOutput {
                                    pixels,
                                    from_cache: true,
                                    upgrade_pending: false,
                                });
                            }
                            // 命中旧规格缩略图：先立刻回传占位图，同时投递低优后台懒升级（§3.2）
                            self.schedule_lazy_upgrade(req, bucket, effective_mtime);
                            return Ok(ThumbResolveOutput {
                                pixels,
                                from_cache: true,
                                upgrade_pending: true,
                            });
                        }
                    }
                }
            } else if !skip_eager_stat && source_online {
                // 确认源文件 mtime 已外部变更：严禁再回退到旧 known_file_hash 污染缓存！
                stale_local_record = true;
            }
        }

        // 路径 B2：若原图未被外部修改且已知 file_hash，优先探测本机 SSD 桶缓存与 NAS L2.5 共享缓存（零原图读取！）
        if !stale_local_record {
            if let Some(known_hash) = req
                .known_file_hash
                .as_deref()
                .map(str::trim)
                .filter(|h| h.len() >= 8)
            {
                let (effective_mtime, source_online) = if skip_eager_stat {
                    (0, true)
                } else {
                    match lazy_mtime.peek_ok() {
                        Some(m) => (m, true),
                        None => (0, false),
                    }
                };
                if let Some(hit) = self.try_resolve_by_known_hash(
                    req,
                    known_hash,
                    bucket,
                    effective_mtime,
                    source_online,
                    now,
                    mem_key,
                    sync_dir.as_deref(),
                    cancel,
                ) {
                    return Ok(hit);
                }
            }
        }

        // 路径 C：缓存未命中或原文件已变更 -> 受原图解码并发闸门限流，读取原图解码生成缩略图
        let file_mtime_ns = lazy_mtime.require_or_classify()?;
        let gen = {
            let _permit = self.decode_gate.acquire(cancel)?;
            generate_thumb_pixels(
                &req.source_path,
                &self.cache,
                bucket,
                req.tier,
                req.display_tier,
                req.requested_edge,
                file_mtime_ns,
                stale_local_record,
                cancel,
            )?
        };

        if let Some(byte_size) = gen.persisted_bytes {
            let _ = self.index.upsert_with_gc(
                &self.cache,
                &ThumbCacheRecord {
                    asset_id: req.asset_id.clone(),
                    file_mtime_ns,
                    bucket_size: bucket,
                    tier: req.tier,
                    thumb_width: gen.disk_width,
                    thumb_height: gen.disk_height,
                    is_cropped: gen.pixels.is_cropped,
                    byte_size,
                    last_accessed_at: now,
                    source_hash: gen.pixels.source_hash.clone(),
                },
            );
            self.maybe_schedule_quota_eviction();
            if let (Some(dir), Some(webp_bytes)) = (sync_dir, gen.webp_bytes) {
                self.schedule_shared_upload(
                    dir,
                    bucket,
                    req.tier,
                    gen.pixels.source_hash.clone(),
                    webp_bytes,
                    false,
                );
            }
        } else if stale_local_record {
            // 修改后的小图触发直通跳过：移除过期索引记录防死循环
            self.index.remove(&req.asset_id);
        }

        self.lru.insert(mem_key.clone(), Arc::clone(&gen.pixels));
        Ok(ThumbResolveOutput {
            pixels: gen.pixels,
            from_cache: false,
            upgrade_pending: false,
        })
    }

    /// 高速滚动专用缓存只读通道：仅查内存 LRU 与本机 SSD WebP 缓存，彻底规避原图解码与远程 stat。
    fn resolve_cache_only(
        &self,
        req: &ThumbRequest,
        bucket: u32,
        mem_key: &ThumbMemKey,
        cancel: &AtomicBool,
    ) -> MiaoResult<ThumbResolveOutput> {
        check_cancelled(cancel)?;
        if let Some(hit) = self.try_memory_hit(req) {
            return Ok(hit);
        }
        if let Some(rec) = self.index.get(&req.asset_id) {
            if !rec.source_hash.is_empty() {
                if let Some(webp_bytes) =
                    self.cache.read_bucket_thumb(rec.bucket_size, &rec.source_hash)
                {
                    if let Ok(cache_path) =
                        self.cache.bucket_thumb_path(rec.bucket_size, &rec.source_hash)
                    {
                        if let Ok(pixels) = decode_cached_webp_to_pixels(
                            &webp_bytes,
                            cache_path,
                            rec.source_hash.clone(),
                            rec.bucket_size,
                            rec.tier,
                            rec.is_cropped,
                            req.requested_edge,
                            rec.file_mtime_ns,
                            cancel,
                        ) {
                            let exact_or_higher =
                                rec.bucket_size >= bucket && rec.tier >= req.tier;
                            if exact_or_higher {
                                self.lru.insert(mem_key.clone(), Arc::clone(&pixels));
                            }
                            return Ok(ThumbResolveOutput {
                                pixels,
                                from_cache: true,
                                upgrade_pending: !exact_or_higher,
                            });
                        }
                    }
                }
            }
        }
        if let Some(known_hash) = req
            .known_file_hash
            .as_deref()
            .map(str::trim)
            .filter(|h| h.len() >= 8)
        {
            if let Some((found_bucket, local_path, webp_bytes)) =
                self.cache.find_best_thumb(known_hash, bucket)
            {
                let b = quantize_disk_bucket(found_bucket);
                let found_tier = infer_shared_tier(b);
                if let Ok(pixels) = decode_cached_webp_to_pixels(
                    &webp_bytes,
                    local_path,
                    known_hash.to_string(),
                    b,
                    found_tier,
                    false,
                    req.requested_edge,
                    0,
                    cancel,
                ) {
                    let exact_or_higher = b >= bucket && found_tier >= req.tier;
                    if exact_or_higher {
                        self.lru.insert(mem_key.clone(), Arc::clone(&pixels));
                    }
                    return Ok(ThumbResolveOutput {
                        pixels,
                        from_cache: true,
                        upgrade_pending: !exact_or_higher,
                    });
                }
            }
        }
        Err(MiaoError::Cancelled("高速滚动仅读取本地已缓存缩略图".into()))
    }

    /// 凭借已知 `file_hash` 依次命中本机 SSD（L2）或 NAS 共享目录（L2.5），彻底绕过原图读取。
    #[allow(clippy::too_many_arguments)]
    fn try_resolve_by_known_hash(
        self: &Arc<Self>,
        req: &ThumbRequest,
        known_hash: &str,
        target_bucket: u32,
        file_mtime_ns: i64,
        source_online: bool,
        now: i64,
        mem_key: &ThumbMemKey,
        sync_dir: Option<&Path>,
        cancel: &AtomicBool,
    ) -> Option<ThumbResolveOutput> {
        // 1) L2 本机 SSD 同哈希文件（目标桶优先探测，免无效盘查）
        let local_or_hydrated = if let Some((found_bucket, local_path, webp_bytes)) =
            self.cache.find_best_thumb(known_hash, target_bucket)
        {
                let b = quantize_disk_bucket(found_bucket);
                Some((b, infer_shared_tier(b), local_path, webp_bytes, false))
            } else if let Some(dir) = sync_dir {
                // 2) L2.5 NAS 共享目录命中 -> 拷贝回填至本机 SSD
                let hydrated = try_hydrate_from_shared_cache(&self.cache, dir, known_hash)?;
                Some((
                    hydrated.bucket,
                    hydrated.tier,
                    hydrated.local_path,
                    hydrated.webp_bytes,
                    true,
                ))
            } else {
                None
            };

        let (found_bucket, found_tier, local_path, webp_bytes, from_nas) = local_or_hydrated?;
        let byte_size = webp_bytes.len() as u64;
        let pixels = decode_cached_webp_to_pixels(
            &webp_bytes,
            local_path,
            known_hash.to_string(),
            found_bucket,
            found_tier,
            false,
            req.requested_edge,
            file_mtime_ns,
            cancel,
        )
        .ok()?;

        if source_online {
            let _ = self.index.upsert_with_gc(
                &self.cache,
                &ThumbCacheRecord {
                    asset_id: req.asset_id.clone(),
                    file_mtime_ns,
                    bucket_size: found_bucket,
                    tier: found_tier,
                    thumb_width: pixels.natural_width,
                    thumb_height: pixels.natural_height,
                    is_cropped: false,
                    byte_size,
                    last_accessed_at: now,
                    source_hash: known_hash.to_string(),
                },
            );
        }
        if from_nas {
            self.shared_counters
                .nas_hydrated
                .fetch_add(1, Ordering::Relaxed);
            self.maybe_schedule_quota_eviction();
        }

        let exact_or_higher = found_bucket >= target_bucket && found_tier >= req.tier;
        if exact_or_higher || !source_online {
            self.lru.insert(mem_key.clone(), Arc::clone(&pixels));
            return Some(ThumbResolveOutput {
                pixels,
                from_cache: true,
                upgrade_pending: false,
            });
        }

        // 命中了同事上传的低桶共享图（如 384px）：立刻作为占位图上屏，后台低优懒升级并回传高桶
        self.schedule_lazy_upgrade(req, target_bucket, file_mtime_ns);
        Some(ThumbResolveOutput {
            pixels,
            from_cache: true,
            upgrade_pending: true,
        })
    }

    /// 异步低优先级回传新生成的 WebP 到 NAS 共享目录（零阻塞视口首帧，只读权限静默跳过）。
    fn schedule_shared_upload(
        self: &Arc<Self>,
        sync_dir: PathBuf,
        bucket: u32,
        tier: ThumbTier,
        source_hash: String,
        webp_bytes: Vec<u8>,
        overwrite_same_bucket: bool,
    ) {
        let dedup_key = (source_hash.clone(), bucket, tier);
        {
            let mut set = self.inflight_uploads.lock();
            if set.len() >= 32 || !set.insert(dedup_key.clone()) {
                return;
            }
        }
        let engine = Arc::clone(self);
        self.scheduler.submit(ThumbPriority::Low, move |_tid, cancel| {
            let _guard = HashSetGuard {
                set: &engine.inflight_uploads,
                key: Some(dedup_key),
            };
            if !cancel.load(Ordering::Relaxed)
                && write_shared_thumb_if_better(
                    &sync_dir,
                    bucket,
                    tier,
                    &source_hash,
                    &webp_bytes,
                    overwrite_same_bucket,
                )
            {
                engine
                    .shared_counters
                    .nas_uploaded
                    .fetch_add(1, Ordering::Relaxed);
            }
        });
    }

    /// 启动受本地 SSD 配额（70%）约束的后台低并发 NAS 共享缩略图预热（非阻塞取消旧任务，绝不阻塞 GUI 主线程）。
    pub fn start_nas_prewarm(self: &Arc<Self>, db_path: PathBuf, sync_dir: PathBuf) {
        let disk_quota_mb = self.config.read().disk_quota_mb;
        let mut slot_guard = self.prewarm_slot.lock();
        if let Some((prev_cancel, prev_handle)) = slot_guard.take() {
            prev_cancel.store(true, Ordering::Release);
            self.retire_prewarm_handle(prev_handle);
        }
        let next_slot = spawn_nas_prewarm(
            db_path,
            sync_dir,
            self.cache.clone(),
            Arc::clone(&self.index),
            Arc::clone(&self.shared_counters),
            disk_quota_mb,
        );
        *slot_guard = Some(next_slot);
    }

    /// 非阻塞置位取消正在运行的后台 NAS 缩略图预热线程（句柄延后至 `shutdown` 回收，严禁阻塞 GUI 线程）。
    pub fn cancel_nas_prewarm(&self) {
        let prev = self.prewarm_slot.lock().take();
        if let Some((cancel, handle)) = prev {
            cancel.store(true, Ordering::Release);
            self.retire_prewarm_handle(handle);
        }
    }

    /// 启动单线程低优先级后台缩略图预生成（非阻塞取消旧任务，绝不阻塞 GUI 主线程，绝不污染内存 LRU）。
    pub fn start_bg_pregen(self: &Arc<Self>, db_path: PathBuf, bucket: u32) {
        let mut slot_guard = self.bg_pregen_slot.lock();
        if let Some((prev_cancel, prev_handle)) = slot_guard.take() {
            prev_cancel.store(true, Ordering::Release);
            self.retire_prewarm_handle(prev_handle);
        }
        let next_slot = spawn_bg_pregen(
            Arc::downgrade(self),
            Arc::clone(&self.bg_pregen_counters),
            db_path,
            bucket,
        );
        *slot_guard = Some(next_slot);
    }

    /// 非阻塞取消正在运行的后台缩略图预生成线程（句柄延后至 `shutdown` 回收）。
    pub fn cancel_bg_pregen(&self) {
        let prev = self.bg_pregen_slot.lock().take();
        if let Some((cancel, handle)) = prev {
            cancel.store(true, Ordering::Release);
            self.retire_prewarm_handle(handle);
        }
    }

    fn retire_prewarm_handle(&self, handle: std::thread::JoinHandle<()>) {
        let mut retired = self.retired_prewarms.lock();
        retired.retain(|h| !h.is_finished());
        if !handle.is_finished() {
            retired.push(handle);
        }
    }

    /// 后台投递去重的低优懒升级任务，完成后原子替换并回调通知 QML 递增单卡片版本号。
    fn schedule_lazy_upgrade(
        self: &Arc<Self>,
        req: &ThumbRequest,
        target_bucket: u32,
        fallback_mtime_ns: i64,
    ) {
        let dedup_key = (req.asset_id.clone(), target_bucket, req.tier);
        {
            let mut set = self.inflight_upgrades.lock();
            if !set.insert(dedup_key.clone()) {
                return;
            }
        }

        let engine = Arc::clone(self);
        let asset_id = req.asset_id.clone();
        let source_path = req.source_path.clone();
        let tier = req.tier;
        let display_tier = req.display_tier;
        let requested_edge = req.requested_edge;

        self.scheduler.submit(ThumbPriority::Low, move |_tid, cancel| {
            let _guard = HashSetGuard {
                set: &engine.inflight_upgrades,
                key: Some(dedup_key),
            };
            if cancel.load(Ordering::Relaxed) || engine.fast_scrolling.load(Ordering::Relaxed) {
                return;
            }
            let file_mtime_ns = read_mtime_ns(&source_path).unwrap_or(fallback_mtime_ns);
            if cancel.load(Ordering::Relaxed) || engine.fast_scrolling.load(Ordering::Relaxed) {
                return;
            }
            let sync_dir = engine.config.read().sync_thumbs_dir.clone();
            let result = match engine.decode_gate.acquire(cancel) {
                Ok(_permit) => {
                    if engine.fast_scrolling.load(Ordering::Relaxed) {
                        return;
                    }
                    generate_thumb_pixels(
                        &source_path,
                        &engine.cache,
                        target_bucket,
                        tier,
                        display_tier,
                        requested_edge,
                        file_mtime_ns,
                        true,
                        cancel,
                    )
                }
                Err(e) => Err(e),
            };

            if cancel.load(Ordering::Relaxed) {
                return;
            }

            if let Ok(gen) = result {
                let now = now_ms();
                if let Some(byte_size) = gen.persisted_bytes {
                    let _ = engine.index.upsert_with_gc(
                        &engine.cache,
                        &ThumbCacheRecord {
                            asset_id: asset_id.clone(),
                            file_mtime_ns,
                            bucket_size: target_bucket,
                            tier,
                            thumb_width: gen.disk_width,
                            thumb_height: gen.disk_height,
                            is_cropped: gen.pixels.is_cropped,
                            byte_size,
                            last_accessed_at: now,
                            source_hash: gen.pixels.source_hash.clone(),
                        },
                    );
                    engine.maybe_schedule_quota_eviction();
                    if let (Some(dir), Some(webp_bytes)) = (sync_dir, gen.webp_bytes) {
                        engine.schedule_shared_upload(
                            dir,
                            target_bucket,
                            tier,
                            gen.pixels.source_hash.clone(),
                            webp_bytes,
                            true,
                        );
                    }
                } else {
                    // 小图直通跳过不再保留旧低规格索引行，杜绝下次冷启无限触发懒升级
                    engine.index.remove(&asset_id);
                }

                // 将新生成的高质量像素放进内存 LRU，单卡片刷版本号时直接 0ms 零拷贝命中
                engine.lru.insert(
                    ThumbMemKey {
                        asset_id: asset_id.clone(),
                        bucket: target_bucket,
                        tier,
                        lod_edge: 0,
                        requested_edge,
                    },
                    Arc::clone(&gen.pixels),
                );

                let listener = engine.upgrade_listener.read().clone();
                if let Some(cb) = listener {
                    cb(ThumbUpgradeEvent {
                        asset_id,
                        bucket: target_bucket,
                        tier,
                        thumb_width: gen.disk_width,
                        thumb_height: gen.disk_height,
                        is_cropped: gen.pixels.is_cropped,
                    });
                }
            }
        });
    }

    fn maybe_schedule_quota_eviction(self: &Arc<Self>) {
        let cfg = self.config.read().clone();
        let quota_bytes = cfg.disk_quota_mb.saturating_mul(1024 * 1024);
        if quota_bytes == 0 || self.index.disk_stats().total_bytes <= quota_bytes {
            return;
        }
        if self.evict_scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let engine = Arc::clone(self);
        self.scheduler.submit(ThumbPriority::Low, move |_tid, cancel| {
            let _flag_guard = AtomicFlagGuard(&engine.evict_scheduled);
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let live_quota = engine.config.read().disk_quota_mb;
            let _ = engine.evict_to_quota(live_quota);
        });
    }

    /// 按指定磁盘配额（MB）立即执行一次磁盘 LRU 淘汰。
    pub fn evict_to_quota(&self, quota_mb: u64) -> MiaoResult<EvictReport> {
        let active_bucket = self.active_bucket();
        let tier = self.config.read().tier;
        let quota_bytes = quota_mb.saturating_mul(1024 * 1024);
        self.index
            .evict_to_quota(&self.cache, quota_bytes, active_bucket, tier)
    }

    /// 用户手动清空全部本地缩略图缓存（先停预热与预生成，再清内存 LRU + 磁盘 `thumbs/` + SQLite 表）。
    pub fn clear_all(&self) -> MiaoResult<()> {
        self.cancel_nas_prewarm();
        self.cancel_bg_pregen();
        self.lru.clear();
        self.index.clear_all()?;
        let thumbs_dir = self.cache.root().join("thumbs");
        if thumbs_dir.exists() {
            let _ = fs::remove_dir_all(&thumbs_dir);
        }
        Ok(())
    }

    /// 失效单个素材的内存与索引记录（重建缩略图或资产删改时调用）。
    pub fn invalidate_asset(&self, asset_id: &str) {
        self.lru.invalidate_asset(asset_id);
        self.index.remove(asset_id);
    }

    /// 主动收缩内存 LRU 占用至 `target_bytes` 以下（保留额定上限不变，供闲置/切库/关闭大图后回收内存）。
    pub fn trim_memory(&self, target_bytes: usize) -> ThumbMemoryStats {
        self.lru.trim_to_bytes(target_bytes);
        self.lru.stats()
    }

    pub fn stats(&self) -> ThumbEngineStats {
        let cfg = self.config.read();
        ThumbEngineStats {
            disk: self.index.disk_stats(),
            disk_quota_mb: cfg.disk_quota_mb,
            memory: self.lru.stats(),
            scheduler: self.scheduler.stats(),
            shared: self.shared_counters.snapshot(),
            pregen: self.bg_pregen_counters.snapshot(),
            tier: cfg.tier,
            display_tier: cfg.display_tier,
        }
    }

    /// 优雅关闭（退出阶段调用：先停预热与预生成并等待全部后台线程退出 → 刷出访问时间戳 → 关闭工作池）。
    pub fn shutdown(&self) {
        self.cancel_nas_prewarm();
        self.cancel_bg_pregen();
        let retired: Vec<std::thread::JoinHandle<()>> = {
            let mut guard = self.retired_prewarms.lock();
            std::mem::take(&mut *guard)
        };
        for h in retired {
            let _ = h.join();
        }
        self.scheduler.shutdown();
        self.index.flush_touches();
    }
}

/// 比较磁盘索引记录的 `mtime_ns` 与当前文件 `mtime_ns`。
///
/// 兼容预热/同步从 `assets.mtime_ms` 写入的整毫秒时间戳（低 6 位为 0）与 Windows NTFS 100ns 精度双向对比。
#[inline]
pub(crate) fn mtime_matches(recorded_ns: i64, current_ns: i64) -> bool {
    if recorded_ns == current_ns {
        return true;
    }
    if (recorded_ns > 0 && recorded_ns % 1_000_000 == 0)
        || (current_ns > 0 && current_ns % 1_000_000 == 0)
    {
        return (recorded_ns / 1_000_000) == (current_ns / 1_000_000);
    }
    false
}

/// 惰性单次 `stat()` 缓存：确保一次解析流程至多只触发一次文件系统元数据读取，
/// 并在 L1/L2/L2.5 命中且允许免 stat 时保持 0 次系统调用。
struct LazyMtime<'a> {
    path: &'a Path,
    cached: Option<MiaoResult<i64>>,
}

impl<'a> LazyMtime<'a> {
    fn new(path: &'a Path) -> Self {
        Self { path, cached: None }
    }

    fn peek_ok(&mut self) -> Option<i64> {
        if self.cached.is_none() {
            self.cached = Some(read_mtime_ns(self.path));
        }
        self.cached.as_ref().and_then(|r| r.as_ref().ok().copied())
    }

    fn require_or_classify(&mut self) -> MiaoResult<i64> {
        let res = self
            .cached
            .take()
            .unwrap_or_else(|| read_mtime_ns(self.path));
        match res {
            Ok(m) => Ok(m),
            Err(e) => Err(classify_missing_source(self.path, e)),
        }
    }
}

/// 判断路径是否为 UNC / SMB 网络路径（Windows `\\server\share` 或 `\\?\UNC\...`）。
fn is_unc_path(path: &Path) -> bool {
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        return matches!(
            prefix.kind(),
            std::path::Prefix::UNC(_, _) | std::path::Prefix::VerbatimUNC(_, _)
        );
    }
    let s = path.to_string_lossy();
    s.starts_with("\\\\") || s.starts_with("//")
}

/// 在工作线程内区分磁盘卷离线（`VolumeOffline`）与普通文件缺失，绝不在 GUI 主线程同步调用 `exists()`。
fn classify_missing_source(path: &Path, err: MiaoError) -> MiaoError {
    let mut prefix_root = PathBuf::new();
    let mut has_prefix = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                prefix_root.push(p.as_os_str());
                has_prefix = true;
            }
            Component::RootDir => {
                prefix_root.push(comp.as_os_str());
                break;
            }
            _ => break,
        }
    }
    if has_prefix && !prefix_root.exists() {
        return MiaoError::VolumeOffline(format!("磁盘卷不可达：{}", prefix_root.display()));
    }
    err
}

pub(crate) fn read_mtime_ns(path: &Path) -> MiaoResult<i64> {
    let meta = fs::metadata(path)?;
    let ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    Ok(ns)
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "thumb_engine_tests.rs"]
mod tests;
