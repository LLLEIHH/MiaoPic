//! 缩略图系统总控引擎：内存 LRU + SQLite `thumb_cache` + 多级 LIFO 调度 + 后台懒升级 + 磁盘配额清理。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use parking_lot::{Condvar, Mutex, RwLock};

use crate::db::migrate::now_ms;
use crate::error::{MiaoError, MiaoResult};

use super::asset_enrich::{
    load_unenriched_asset_ids, persist_asset_enrichment, strip_asset_key_prefix, AssetEnrichPayload,
};
use super::cache::CacheStore;
use super::thumb_db::{
    EvictReport, ThumbCacheIndex, ThumbCacheRecord, ThumbDiskStats, COLOR_PIPE_VERSION,
};
use super::thumb_generate::{
    check_cancelled, decode_cached_webp_to_pixels, generate_lod_pixels, generate_thumb_pixels,
    GeneratedThumb,
};
use super::thumb_lru::{
    CachedThumbPixels, ThumbMemKey, ThumbMemoryLru, ThumbMemoryStats, ThumbWebpLru,
};
use super::thumb_policy::{
    detect_system_memory_bytes, init_global_rayon_pool, normalize_storage_bucket,
    quantize_disk_bucket, recommended_worker_threads, DisplayTier, ThumbTier,
};
use super::thumb_pregen::{spawn_bg_pregen, BgPregenCounters, BgPregenStats};
use super::thumb_scheduler::{SchedulerStats, ThumbPriority, ThumbScheduler};
use super::thumb_shared::{
    infer_shared_tier_for, spawn_nas_prewarm, try_hydrate_from_shared_cache,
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

/// 后台懒升级或单遍富化回写完成通知事件（用于精准递增单张卡片 `v={revision}` 并在宽高比更新时增量重排）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbUpgradeEvent {
    pub asset_id: String,
    pub bucket: u32,
    pub tier: ThumbTier,
    pub thumb_width: u32,
    pub thumb_height: u32,
    pub is_cropped: bool,
    pub natural_width: u32,
    pub natural_height: u32,
    pub file_hash: String,
    pub dims_updated: bool,
    pub visual_upgrade: bool,
}

/// 引擎运行时配置（可热更新，不重建引擎、不清空缓存）。
#[derive(Debug, Clone)]
pub struct ThumbEngineConfig {
    pub tier: ThumbTier,
    pub display_tier: DisplayTier,
    /// 前端显式选定或自动推荐的目标磁盘像素桶（`0` 表示由 `display_tier.base_bucket` 推导）
    pub preferred_bucket: u32,
    /// 显示器最大 DPR（默认 1.5）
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
            preferred_bucket: 0,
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

struct DecodeGateState {
    active: usize,
    waiting_fg: usize,
}

/// 重型原图解码并发闸门（最多 2 路完整大图并发解码，杜绝瞬时堆峰；
/// `max_permits >= 2` 时始终为前景 `High/Medium` 预留至少 1 个名额，禁止后台预生成/低优懒升级饿死视口请求）。
struct DecodeGate {
    state: Mutex<DecodeGateState>,
    cv: Condvar,
    max_permits: usize,
    max_bg_permits: usize,
}

pub(crate) struct DecodePermit<'a> {
    gate: &'a DecodeGate,
}

impl Drop for DecodePermit<'_> {
    fn drop(&mut self) {
        let mut st = self.gate.state.lock();
        st.active = st.active.saturating_sub(1);
        self.gate.cv.notify_all();
    }
}

impl DecodeGate {
    fn new(max_permits: usize) -> Self {
        let max_permits = max_permits.max(1);
        let max_bg_permits = if max_permits >= 2 { max_permits - 1 } else { 1 };
        Self {
            state: Mutex::new(DecodeGateState { active: 0, waiting_fg: 0 }),
            cv: Condvar::new(),
            max_permits,
            max_bg_permits,
        }
    }

    fn acquire_foreground(&self, cancel: &AtomicBool) -> MiaoResult<DecodePermit<'_>> {
        let mut st = self.state.lock();
        st.waiting_fg += 1;
        loop {
            if check_cancelled(cancel).is_err() {
                st.waiting_fg = st.waiting_fg.saturating_sub(1);
                if st.waiting_fg == 0 {
                    self.cv.notify_all();
                }
                return Err(MiaoError::Cancelled("缩略图解码任务已取消".into()));
            }
            if st.active < self.max_permits {
                st.waiting_fg = st.waiting_fg.saturating_sub(1);
                st.active += 1;
                if st.waiting_fg == 0 {
                    self.cv.notify_all();
                }
                return Ok(DecodePermit { gate: self });
            }
            self.cv.wait_for(&mut st, Duration::from_millis(15));
        }
    }

    /// 判断快速缓存池是否应将未命中本地缓存的重型原图解码移交 `heavy_scheduler`：
    /// 当解码闸门已满，或活跃重型解码数已达到 `fast_workers - 1`（至少为快速池保留 1 个专职响应 `<2ms` 缓存命中的线程）时立即移交。
    fn should_handoff_heavy(&self, fast_workers: usize) -> bool {
        let active = self.state.lock().active;
        active >= self.max_permits || active >= fast_workers.saturating_sub(1).max(1)
    }

    fn acquire_background(&self, cancel: &AtomicBool) -> MiaoResult<DecodePermit<'_>> {
        let mut st = self.state.lock();
        loop {
            check_cancelled(cancel)?;
            if st.active < self.max_bg_permits && st.waiting_fg == 0 {
                st.active += 1;
                return Ok(DecodePermit { gate: self });
            }
            self.cv.wait_for(&mut st, Duration::from_millis(15));
        }
    }
}

struct SharedUploadJob {
    sync_dir: PathBuf,
    bucket: u32,
    tier: ThumbTier,
    source_hash: String,
    webp_bytes: Vec<u8>,
    overwrite_same_bucket: bool,
}

struct UploadQueueInner {
    jobs: VecDeque<SharedUploadJob>,
    inflight: HashSet<(String, u32, ThumbTier)>,
    shutdown: bool,
}

/// 独立 NAS SMB 回传单线程队列（懒启动，仅在配置共享目录并产生回传时创建线程，彻底避免慢 SMB I/O 占死解码工作线程）。
struct SharedUploadWorker {
    shared: Arc<(Mutex<UploadQueueInner>, Condvar)>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl SharedUploadWorker {
    fn new() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(UploadQueueInner {
                    jobs: VecDeque::with_capacity(32),
                    inflight: HashSet::with_capacity(32),
                    shutdown: false,
                }),
                Condvar::new(),
            )),
            handle: Mutex::new(None),
        }
    }

    fn enqueue(&self, job: SharedUploadJob, counters: &Arc<SharedCacheCounters>) {
        let dedup_key = (job.source_hash.clone(), job.bucket, job.tier);
        {
            let mut inner = self.shared.0.lock();
            if inner.shutdown || inner.inflight.len() >= 32 || !inner.inflight.insert(dedup_key) {
                return;
            }
            inner.jobs.push_back(job);
            self.shared.1.notify_one();
        }
        let mut h = self.handle.lock();
        if h.is_none() {
            let shared = Arc::clone(&self.shared);
            let counters = Arc::clone(counters);
            if let Ok(jh) = std::thread::Builder::new()
                .name("miaopic-nas-upload".into())
                .spawn(move || {
                    loop {
                        let job = {
                            let mut inner = shared.0.lock();
                            loop {
                                if inner.shutdown {
                                    return;
                                }
                                if let Some(j) = inner.jobs.pop_front() {
                                    break j;
                                }
                                shared.1.wait(&mut inner);
                            }
                        };
                        let key = (job.source_hash.clone(), job.bucket, job.tier);
                        let ok = write_shared_thumb_if_better(
                            &job.sync_dir,
                            job.bucket,
                            job.tier,
                            &job.source_hash,
                            &job.webp_bytes,
                            job.overwrite_same_bucket,
                        );
                        if ok {
                            counters.nas_uploaded.fetch_add(1, Ordering::Relaxed);
                        }
                        shared.0.lock().inflight.remove(&key);
                    }
                })
            {
                *h = Some(jh);
            }
        }
    }

    fn shutdown(&self) {
        {
            let mut inner = self.shared.0.lock();
            inner.shutdown = true;
            inner.jobs.clear();
            inner.inflight.clear();
            self.shared.1.notify_all();
        }
        if let Some(jh) = self.handle.lock().take() {
            let _ = jh.join();
        }
    }
}

struct EnrichWriteJob {
    db_path: PathBuf,
    asset_key: String,
    bucket: u32,
    tier: ThumbTier,
    thumb_width: u32,
    thumb_height: u32,
    is_cropped: bool,
    observed_mtime_ms: i64,
    payload: AssetEnrichPayload,
}

struct EnrichQueueInner {
    jobs: VecDeque<EnrichWriteJob>,
    inflight: HashSet<(PathBuf, String)>,
    busy: bool,
    shutdown: bool,
}

/// 独立单线程富化回写器（懒启动）：将视口单遍解码产出的哈希/宽高/主色调/dHash/EXIF 异步落盘 `library.db`，零阻塞首屏出图。
struct EnrichWriter {
    shared: Arc<(Mutex<EnrichQueueInner>, Condvar)>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl EnrichWriter {
    fn new() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(EnrichQueueInner {
                    jobs: VecDeque::with_capacity(64),
                    inflight: HashSet::with_capacity(64),
                    busy: false,
                    shutdown: false,
                }),
                Condvar::new(),
            )),
            handle: Mutex::new(None),
        }
    }

    fn enqueue(
        &self,
        job: EnrichWriteJob,
        unenriched_ids: &Arc<RwLock<HashSet<String>>>,
        upgrade_listener: &Arc<RwLock<Option<UpgradeListener>>>,
    ) {
        let bare_id = strip_asset_key_prefix(&job.asset_key).to_string();
        let dedup_key = (job.db_path.clone(), bare_id);
        {
            let mut inner = self.shared.0.lock();
            if inner.shutdown || inner.inflight.len() >= 512 || !inner.inflight.insert(dedup_key) {
                return;
            }
            inner.jobs.push_back(job);
            self.shared.1.notify_one();
        }
        let mut h = self.handle.lock();
        if h.is_none() {
            let shared = Arc::clone(&self.shared);
            let unenriched = Arc::clone(unenriched_ids);
            let listener = Arc::clone(upgrade_listener);
            if let Ok(jh) = std::thread::Builder::new()
                .name("miaopic-asset-enrich".into())
                .spawn(move || loop {
                    let job = {
                        let mut inner = shared.0.lock();
                        loop {
                            if inner.shutdown {
                                inner.busy = false;
                                shared.1.notify_all();
                                return;
                            }
                            if let Some(j) = inner.jobs.pop_front() {
                                inner.busy = true;
                                break j;
                            }
                            inner.busy = false;
                            shared.1.notify_all();
                            shared.1.wait(&mut inner);
                        }
                    };
                    let bare_id = strip_asset_key_prefix(&job.asset_key).to_string();
                    let key = (job.db_path.clone(), bare_id.clone());
                    if let Ok(outcome) = persist_asset_enrichment(
                        &job.db_path,
                        &job.asset_key,
                        job.observed_mtime_ms,
                        &job.payload,
                    ) {
                        unenriched.write().remove(&bare_id);
                        if outcome.dims_changed || outcome.hash_filled {
                            if let Some(cb) = listener.read().clone() {
                                cb(ThumbUpgradeEvent {
                                    asset_id: job.asset_key,
                                    bucket: job.bucket,
                                    tier: job.tier,
                                    thumb_width: job.thumb_width,
                                    thumb_height: job.thumb_height,
                                    is_cropped: job.is_cropped,
                                    natural_width: outcome.natural_width,
                                    natural_height: outcome.natural_height,
                                    file_hash: outcome.file_hash,
                                    dims_updated: outcome.dims_changed,
                                    visual_upgrade: false,
                                });
                            }
                        }
                    }
                    let mut inner = shared.0.lock();
                    inner.inflight.remove(&key);
                    inner.busy = false;
                    shared.1.notify_all();
                })
            {
                *h = Some(jh);
            }
        }
    }

    /// 切换或关闭素材库时丢弃队列中尚未执行的旧库写回任务，并等待当前在途单条短事务结束（通常 <2ms）。
    fn clear_pending_and_wait_idle(&self) {
        let mut inner = self.shared.0.lock();
        inner.jobs.clear();
        inner.inflight.clear();
        while inner.busy && !inner.shutdown {
            self.shared.1.wait_for(&mut inner, Duration::from_millis(20));
        }
    }

    fn shutdown(&self) {
        {
            let mut inner = self.shared.0.lock();
            inner.shutdown = true;
            inner.jobs.clear();
            inner.inflight.clear();
            self.shared.1.notify_all();
        }
        if let Some(jh) = self.handle.lock().take() {
            let _ = jh.join();
        }
    }
}

/// 清空缓存世代屏障：防止 `clear_all()` 期间在途的解码、懒升级、后台预生成与 NAS 预热
/// 将旧世代的 WebP / SQLite 记录 / LRU 条目回填到已清空的缓存中。
/// 锁序约定：`ClearFence::lock` 始终为最外层锁（严禁在持有 `lru` / `index` 时获取）。
pub(crate) struct ClearFence {
    generation: AtomicU64,
    lock: RwLock<()>,
}

impl ClearFence {
    pub(crate) fn new() -> Self {
        Self { generation: AtomicU64::new(0), lock: RwLock::new(()) }
    }

    pub(crate) fn current(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// 仅当世代仍等于 `expected_gen` 时，在读锁保护下执行写入闭包（与 `clear_all()` 互斥）。
    pub(crate) fn run_if_current<R>(&self, expected_gen: u64, f: impl FnOnce() -> R) -> Option<R> {
        if self.generation.load(Ordering::Acquire) != expected_gen {
            return None;
        }
        let _guard = self.lock.read();
        if self.generation.load(Ordering::Acquire) != expected_gen {
            return None;
        }
        Some(f())
    }

    /// 递增世代并获取独占写锁，等待所有旧世代正在执行的写入操作退出后再清空缓存。
    pub(crate) fn begin_clear(&self) -> parking_lot::RwLockWriteGuard<'_, ()> {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.lock.write()
    }

    pub(crate) fn read_lock(&self) -> parking_lot::RwLockReadGuard<'_, ()> {
        self.lock.read()
    }
}

fn clone_miao_error(err: &MiaoError) -> MiaoError {
    match err {
        MiaoError::InvalidArgs(s) => MiaoError::InvalidArgs(s.clone()),
        MiaoError::DbLocked(s) => MiaoError::DbLocked(s.clone()),
        MiaoError::DbMigration(s) => MiaoError::DbMigration(s.clone()),
        MiaoError::VolumeOffline(s) => MiaoError::VolumeOffline(s.clone()),
        MiaoError::AssetNotFound(s) => MiaoError::AssetNotFound(s.clone()),
        MiaoError::UnsupportedFormat(s) => MiaoError::UnsupportedFormat(s.clone()),
        MiaoError::DecodeFailed(s) => MiaoError::DecodeFailed(s.clone()),
        MiaoError::QuerySyntax(s) => MiaoError::QuerySyntax(s.clone()),
        MiaoError::IoPermission(s) => MiaoError::IoPermission(s.clone()),
        MiaoError::Cancelled(s) => MiaoError::Cancelled(s.clone()),
        MiaoError::PluginTimeout(s) => MiaoError::PluginTimeout(s.clone()),
        MiaoError::PluginDenied(s) => MiaoError::PluginDenied(s.clone()),
        MiaoError::Unknown(s) => MiaoError::Unknown(s.clone()),
    }
}

enum InflightOutcome {
    Ok(ThumbResolveOutput),
    Err(MiaoError),
    Retry,
}

/// 常规缩略图 Singleflight 在途合流状态：防止同键并发重复解码（并将真实错误直接透传给等待方，避免惊群重试）。
struct InflightResolve {
    done: Mutex<Option<InflightOutcome>>,
    cv: Condvar,
}

impl InflightResolve {
    fn new() -> Self {
        Self { done: Mutex::new(None), cv: Condvar::new() }
    }

    fn finish(&self, outcome: InflightOutcome) {
        *self.done.lock() = Some(outcome);
        self.cv.notify_all();
    }

    fn wait(&self, cancel: &AtomicBool) -> MiaoResult<Option<ThumbResolveOutput>> {
        let mut guard = self.done.lock();
        loop {
            match *guard {
                Some(InflightOutcome::Ok(ref out)) => return Ok(Some(out.clone())),
                Some(InflightOutcome::Err(ref err)) => return Err(clone_miao_error(err)),
                Some(InflightOutcome::Retry) => return Ok(None),
                None => {}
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
        // 先移除槽位再唤醒等待者，确保 Retry 路径醒来时不会再次命中旧槽位
        self.map.lock().remove(&self.key);
        let outcome = match res {
            Ok(out) => InflightOutcome::Ok(out.clone()),
            Err(MiaoError::Cancelled(_)) => InflightOutcome::Retry,
            Err(err) => InflightOutcome::Err(clone_miao_error(err)),
        };
        self.slot.finish(outcome);
        self.finished = true;
    }
}

impl Drop for InflightResolveGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.map.lock().remove(&self.key);
            self.slot.finish(InflightOutcome::Err(MiaoError::Unknown(
                "缩略图解析工作线程异常中断".into(),
            )));
        }
    }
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
            cb(self.task_id, Err(MiaoError::Unknown("缩略图工作线程内部异常中断".into())));
        }
    }
}

enum HandoffState {
    /// 主工作线程已决定移交重型队列但尚未获得 `heavy_id`；期间到来的 `cancel()` 置位标记并通知 `heavy_cancel`。
    Pending { heavy_cancel: Arc<AtomicBool>, cancelled: bool },
    /// 已成功提交到 `heavy_scheduler`，持独立取消原子与 `heavy_id`。
    Submitted { heavy_id: u64, heavy_cancel: Arc<AtomicBool> },
}

struct HandoffCleanupGuard<'a> {
    map: &'a Mutex<HashMap<u64, HandoffState>>,
    primary_id: u64,
}
impl Drop for HandoffCleanupGuard<'_> {
    fn drop(&mut self) {
        self.map.lock().remove(&self.primary_id);
    }
}

/// 高性能异步缩略图引擎。
pub struct ThumbEngine {
    cache: CacheStore,
    index: Arc<ThumbCacheIndex>,
    lru: ThumbMemoryLru,
    webp_lru: ThumbWebpLru,
    scheduler: ThumbScheduler,
    /// 重型原图解码/懒升级隔离双通道：防止慢原图占满 `DecodeGate` 阻塞快速 SSD 缓存命中工作线程。
    heavy_scheduler: ThumbScheduler,
    handoff_cancels: Mutex<HashMap<u64, HandoffState>>,
    prewarm_groups: Mutex<HashMap<u8, Vec<u64>>>,
    config: RwLock<ThumbEngineConfig>,
    system_ram_bytes: u64,
    decode_gate: DecodeGate,
    inflight_resolves: Mutex<HashMap<ThumbMemKey, Arc<InflightResolve>>>,
    inflight_upgrades: Mutex<HashSet<(String, u32, ThumbTier)>>,
    upload_worker: SharedUploadWorker,
    enrich_writer: EnrichWriter,
    active_db_path: RwLock<Option<PathBuf>>,
    priority_folder_id: RwLock<Option<String>>,
    unenriched_ids: Arc<RwLock<HashSet<String>>>,
    shared_counters: Arc<SharedCacheCounters>,
    bg_pregen_counters: Arc<BgPregenCounters>,
    fast_scrolling: AtomicBool,
    observed_active_bucket: AtomicU32,
    prewarm_slot: Mutex<Option<PrewarmHandleSlot>>,
    bg_pregen_slot: Mutex<Option<PrewarmHandleSlot>>,
    retired_prewarms: Mutex<Vec<std::thread::JoinHandle<()>>>,
    evict_scheduled: AtomicBool,
    upgrade_listener: Arc<RwLock<Option<UpgradeListener>>>,
    clear_fence: Arc<ClearFence>,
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
        let budget = config.tier.memory_budget_bytes_for_display(config.display_tier, ram);
        let webp_budget =
            config.tier.compressed_memory_budget_bytes_for_display(config.display_tier, ram);

        Ok(Arc::new(Self {
            cache,
            index,
            lru: ThumbMemoryLru::new(budget),
            webp_lru: ThumbWebpLru::new(webp_budget),
            scheduler: ThumbScheduler::new(recommended_worker_threads()),
            heavy_scheduler: ThumbScheduler::new(2),
            handoff_cancels: Mutex::new(HashMap::with_capacity(32)),
            prewarm_groups: Mutex::new(HashMap::with_capacity(4)),
            config: RwLock::new(config),
            system_ram_bytes: ram,
            decode_gate: DecodeGate::new(2),
            inflight_resolves: Mutex::new(HashMap::with_capacity(64)),
            inflight_upgrades: Mutex::new(HashSet::new()),
            upload_worker: SharedUploadWorker::new(),
            enrich_writer: EnrichWriter::new(),
            active_db_path: RwLock::new(None),
            priority_folder_id: RwLock::new(None),
            unenriched_ids: Arc::new(RwLock::new(HashSet::new())),
            shared_counters: Arc::new(SharedCacheCounters::default()),
            bg_pregen_counters: Arc::new(BgPregenCounters::default()),
            fast_scrolling: AtomicBool::new(false),
            observed_active_bucket: AtomicU32::new(0),
            prewarm_slot: Mutex::new(None),
            bg_pregen_slot: Mutex::new(None),
            retired_prewarms: Mutex::new(Vec::new()),
            evict_scheduled: AtomicBool::new(false),
            upgrade_listener: Arc::new(RwLock::new(None)),
            clear_fence: Arc::new(ClearFence::new()),
        }))
    }

    pub fn cache_root(&self) -> &Path {
        self.cache.root()
    }

    /// 绑定当前打开的素材库数据库与活跃目录上下文，用于前景视口单遍解码回写元数据及后台预生成按当前目录优先排序。
    pub fn set_library_context(
        &self,
        db_path: Option<PathBuf>,
        priority_folder_id: Option<String>,
    ) {
        let norm_folder = priority_folder_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        *self.priority_folder_id.write() = norm_folder;

        let db_changed = {
            let cur = self.active_db_path.read();
            *cur != db_path
        };
        if db_changed {
            self.enrich_writer.clear_pending_and_wait_idle();
            *self.active_db_path.write() = db_path.clone();
            let next_ids = db_path
                .as_deref()
                .map(load_unenriched_asset_ids)
                .unwrap_or_default();
            *self.unenriched_ids.write() = next_ids;
        }
    }

    /// 刷新当前素材库的待富化资产提示集合（在导入、重扫或同步完成后调用）。
    pub fn refresh_unenriched_hints(&self) {
        let db_path = self.active_db_path.read().clone();
        let next_ids = db_path
            .as_deref()
            .map(load_unenriched_asset_ids)
            .unwrap_or_default();
        *self.unenriched_ids.write() = next_ids;
    }

    pub(crate) fn priority_folder_id(&self) -> Option<String> {
        self.priority_folder_id.read().clone()
    }

    pub(crate) fn mark_asset_enriched(&self, asset_id_or_key: &str) {
        let bare = strip_asset_key_prefix(asset_id_or_key);
        if !bare.is_empty() {
            self.unenriched_ids.write().remove(bare);
        }
    }

    pub(crate) fn emit_upgrade_event(&self, ev: ThumbUpgradeEvent) {
        if let Some(cb) = self.upgrade_listener.read().clone() {
            cb(ev);
        }
    }

    fn wants_enrichment_for(&self, asset_id: &str, known_hash: Option<&str>) -> Option<PathBuf> {
        let db_path = self.active_db_path.read().clone()?;
        if known_hash.is_none() {
            return Some(db_path);
        }
        let bare = strip_asset_key_prefix(asset_id);
        self.unenriched_ids.read().contains(bare).then_some(db_path)
    }

    /// 通知引擎画廊是否处于高速滚动/拖拽滑块状态（后台预生成与低优懒升级将立即让行暂停）。
    pub fn set_fast_scrolling(&self, active: bool) {
        self.fast_scrolling.store(active, Ordering::Relaxed);
        self.scheduler.set_low_paused(active);
        self.heavy_scheduler.set_low_paused(active);
    }

    pub(crate) fn cache(&self) -> &CacheStore { &self.cache }
    pub(crate) fn index(&self) -> &Arc<ThumbCacheIndex> { &self.index }
    pub(crate) fn shared_counters(&self) -> &Arc<SharedCacheCounters> { &self.shared_counters }
    pub(crate) fn clear_fence(&self) -> &ClearFence { &self.clear_fence }
    pub(crate) fn config_snapshot(&self) -> ThumbEngineConfig { self.config.read().clone() }

    /// 返回当前生效的活跃离散像素桶（优先尊重显式 `preferred_bucket`，否则结合显示器 `max_dpr` 与实际观测请求桶）。
    pub(crate) fn active_bucket(&self) -> u32 {
        let cfg = self.config.read();
        if cfg.preferred_bucket > 0 {
            return quantize_disk_bucket(cfg.preferred_bucket);
        }
        let dpr = if cfg.max_dpr.is_finite() && cfg.max_dpr > 0.0 { cfg.max_dpr } else { 1.5 };
        let base_bucket = cfg.display_tier.base_bucket(cfg.tier, dpr);
        self.observed_active_bucket.load(Ordering::Relaxed).max(base_bucket)
    }

    pub(crate) fn should_yield_background(&self) -> bool {
        self.fast_scrolling.load(Ordering::Relaxed)
            || self.scheduler.has_foreground_work()
            || self.heavy_scheduler.has_foreground_work()
    }

    pub(crate) fn is_asset_inflight(&self, asset_id: &str) -> bool {
        self.inflight_resolves.lock().keys().any(|k| k.asset_id == asset_id)
    }

    pub(crate) fn acquire_background_decode_permit(&self, cancel: &AtomicBool) -> MiaoResult<DecodePermit<'_>> {
        self.decode_gate.acquire_background(cancel)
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
        let budget = next.tier.memory_budget_bytes_for_display(next.display_tier, self.system_ram_bytes);
        let webp_budget =
            next.tier.compressed_memory_budget_bytes_for_display(next.display_tier, self.system_ram_bytes);
        let (sync_changed, bucket_changed) = {
            let mut guard = self.config.write();
            let sync_changed = guard.sync_thumbs_dir != next.sync_thumbs_dir;
            let bucket_changed = guard.tier != next.tier
                || guard.display_tier != next.display_tier
                || guard.preferred_bucket != next.preferred_bucket
                || (guard.max_dpr - next.max_dpr).abs() > 1e-3;
            *guard = next;
            (sync_changed, bucket_changed)
        };
        if bucket_changed {
            self.observed_active_bucket.store(0, Ordering::Relaxed);
        }
        if sync_changed {
            self.cancel_nas_prewarm();
        }
        self.lru.set_max_bytes(budget);
        self.webp_lru.set_max_bytes(webp_budget);
    }

    /// 注册后台懒升级完成监听器（供 FFI 推送 `thumb:upgraded` 事件至 Qt）。
    pub fn set_upgrade_listener(&self, listener: Option<UpgradeListener>) {
        *self.upgrade_listener.write() = listener;
    }

    /// 0ms 纯内存同步探测 Rust 内存 LRU（借用 `&str` 零堆分配快路径，严禁阻塞 Qt GUI 主线程）。
    /// 支持同素材更高规格/无降采样条目兼容复用（例如画廊热缓存 0ms 供文件夹卡片、详情面板与列数缩放命中）。
    pub fn try_memory_hit_borrowed(
        &self,
        asset_id: &str,
        bucket: u32,
        tier: ThumbTier,
        lod_max_edge: u32,
        requested_edge: u32,
    ) -> Option<ThumbResolveOutput> {
        let q_bucket = quantize_disk_bucket(bucket);
        let pixels = self.lru.get_borrowed_compatible(
            asset_id,
            q_bucket,
            tier,
            lod_max_edge,
            requested_edge,
        )?;
        Some(ThumbResolveOutput { pixels, from_cache: true, upgrade_pending: false })
    }

    /// 0ms 纯内存同步探测 Rust 内存 LRU（零文件系统 stat()，严禁阻塞 Qt GUI 主线程）。
    /// 若请求携带有效 `known_file_hash` 且与缓存像素的 `source_hash` 不一致，立即判定为陈旧并失效。
    pub fn try_memory_hit(&self, req: &ThumbRequest) -> Option<ThumbResolveOutput> {
        let hit = self.try_memory_hit_borrowed(
            &req.asset_id,
            req.bucket,
            req.tier,
            req.lod_max_edge,
            req.requested_edge,
        )?;
        if let Some(known_hash) = valid_known_hash(req.known_file_hash.as_deref()) {
            if !hit.pixels.source_hash.is_empty() && hit.pixels.source_hash != known_hash {
                self.lru.invalidate_asset(&req.asset_id);
                return None;
            }
        }
        Some(hit)
    }

    /// 向多级 LIFO 调度器投递异步解码请求，返回可传给 [`Self::cancel`] 的任务 ID。
    pub fn submit_async<F>(self: &Arc<Self>, req: ThumbRequest, on_done: F) -> u64
    where
        F: FnOnce(MiaoResult<ThumbResolveOutput>) + Send + 'static,
    {
        self.submit_async_with_id(req, move |_tid, res| on_done(res))
    }

    /// 向多级 LIFO 调度器投递异步解码请求并在回调中回传精确 `task_id`（panic 安全，零竞态）。
    /// 快速路径在主调度器直接完成 L1/L2 缓存命中；若未命中缓存且重型解码闸门已满且仍有前景任务排队，
    /// 立即平滑移交至隔离重型队列，避免慢原图解码阻塞 SSD WebP 缓存命中。
    pub fn submit_async_with_id<F>(self: &Arc<Self>, req: ThumbRequest, on_done: F) -> u64
    where
        F: FnOnce(u64, MiaoResult<ThumbResolveOutput>) + Send + 'static,
    {
        let engine = Arc::clone(self);
        let priority = req.priority;
        self.scheduler.submit(priority, move |task_id, cancel| {
            let guard = PanicSafeCallback { task_id, cb: Some(on_done) };
            if cancel.load(Ordering::Acquire) {
                guard.invoke(Err(MiaoError::Cancelled("缩略图解码任务已取消".into())));
                return;
            }
            // 快滚只读缓存、已有内存/本地磁盘命中，或快速池仍有富余重解码配额时直接就地完成（零额外调度跳数）
            if req.cache_only
                || engine.try_memory_hit(&req).is_some()
                || (req.lod_max_edge == 0 && engine.has_local_disk_cache_hint(&req))
                || !engine
                    .decode_gate
                    .should_handoff_heavy(engine.scheduler.stats().worker_count)
            {
                let res = engine.resolve_blocking(&req, cancel);
                guard.invoke(res);
                return;
            }

            // 重型原图解码闸门已满且快速缓存队列仍有前景等待任务：平滑移交重型隔离队列释放快速工作线程。
            // 为重型队列分配独立取消原子，并先占位 Pending 再提交，彻底消除主/重双队列共享原子漏减与映射泄漏竞态。
            let heavy_cancel = Arc::new(AtomicBool::new(false));
            {
                let mut map = engine.handoff_cancels.lock();
                if cancel.load(Ordering::Acquire) {
                    drop(map);
                    guard.invoke(Err(MiaoError::Cancelled("缩略图解码任务已取消".into())));
                    return;
                }
                map.insert(
                    task_id,
                    HandoffState::Pending {
                        heavy_cancel: Arc::clone(&heavy_cancel),
                        cancelled: false,
                    },
                );
            }

            let eng2 = Arc::clone(&engine);
            let heavy_id = engine.heavy_scheduler.submit_with_cancel(
                priority,
                Arc::clone(&heavy_cancel),
                move |_htid, hcancel| {
                    let _cleanup = HandoffCleanupGuard {
                        map: &eng2.handoff_cancels,
                        primary_id: task_id,
                    };
                    if hcancel.load(Ordering::Acquire) {
                        guard.invoke(Err(MiaoError::Cancelled("缩略图解码任务已取消".into())));
                        return;
                    }
                    let res = eng2.resolve_blocking(&req, hcancel);
                    guard.invoke(res);
                },
            );

            let need_cancel_heavy = {
                let mut map = engine.handoff_cancels.lock();
                match map.entry(task_id) {
                    std::collections::hash_map::Entry::Occupied(mut occ) => match occ.get() {
                        HandoffState::Pending { cancelled, .. } => {
                            if *cancelled || cancel.load(Ordering::Acquire) {
                                occ.remove();
                                true
                            } else {
                                occ.insert(HandoffState::Submitted {
                                    heavy_id,
                                    heavy_cancel: Arc::clone(&heavy_cancel),
                                });
                                false
                            }
                        }
                        HandoffState::Submitted { .. } => false,
                    },
                    // 重型线程已在 submit 返回前完成并通过 HandoffCleanupGuard 移除条目，不再回插防泄漏
                    std::collections::hash_map::Entry::Vacant(_) => cancel.load(Ordering::Acquire),
                }
            };
            if need_cancel_heavy {
                engine.heavy_scheduler.cancel(heavy_id);
                heavy_cancel.store(true, Ordering::Release);
            }
        })
    }

    fn has_local_disk_cache_hint(&self, req: &ThumbRequest) -> bool {
        if let Some(rec) = self.index.get(&req.asset_id) {
            if !rec.source_hash.is_empty()
                && (self.webp_lru.contains_borrowed(rec.bucket_size, &rec.source_hash)
                    || self.cache.contains_bucket_thumb(rec.bucket_size, &rec.source_hash))
            {
                return true;
            }
        }
        if let Some(kh) = valid_known_hash(req.known_file_hash.as_deref()) {
            let bucket = quantize_disk_bucket(req.bucket);
            if self.webp_lru.contains_borrowed(bucket, kh)
                || self.cache.contains_bucket_thumb(bucket, kh)
            {
                return true;
            }
        }
        false
    }

    fn read_bucket_thumb_cached(
        &self,
        bucket: u32,
        source_hash: &str,
        start_gen: u64,
    ) -> Option<Arc<[u8]>> {
        if let Some(hit) = self.webp_lru.get_borrowed(bucket, source_hash) {
            return Some(hit);
        }
        let disk_bytes = self.cache.read_bucket_thumb(bucket, source_hash)?;
        let shared: Arc<[u8]> = Arc::from(disk_bytes.into_boxed_slice());
        let _ = self.clear_fence.run_if_current(start_gen, || {
            self.webp_lru.insert(bucket, source_hash, Arc::clone(&shared));
        });
        Some(shared)
    }

    /// 启动首屏零额外内存预热：仅把本机 SSD 已有 WebP 的前至多 24 张缩略图并发解码进既有 `ThumbMemoryLru`。
    pub fn prewarm_cached_batch(
        self: &Arc<Self>,
        items: Vec<(String, Option<String>)>,
        bucket: u32,
        tier: ThumbTier,
        display_tier: DisplayTier,
    ) -> usize {
        self.prewarm_cached_window(
            items,
            bucket,
            tier,
            display_tier,
            0,
            ThumbPriority::High,
            0,
            24,
        )
    }

    /// 通用缓存窗口预热（供切文件夹首屏预热、子文件夹封面预热与方向性滚动前瞻预取共用）：
    /// - 仅读本机 SSD 已有 WebP 填入既有 `ThumbMemoryLru`，绝不触发原图解码或提高内存上限；
    /// - 指定 `replace_group > 0` 时自动取消同组旧批次尚未执行的过期预热任务，防止快速切目录/快滚堆积。
    #[allow(clippy::too_many_arguments)]
    pub fn prewarm_cached_window(
        self: &Arc<Self>,
        items: Vec<(String, Option<String>)>,
        bucket: u32,
        tier: ThumbTier,
        display_tier: DisplayTier,
        requested_edge: u32,
        priority: ThumbPriority,
        replace_group: u8,
        max_items: usize,
    ) -> usize {
        let cap = max_items.clamp(1, 64);
        let bucket = quantize_disk_bucket(bucket);
        if replace_group > 0 {
            let stale_ids = {
                let mut groups = self.prewarm_groups.lock();
                groups.remove(&replace_group).unwrap_or_default()
            };
            for tid in stale_ids {
                self.cancel(tid);
            }
        }

        let capped: Vec<_> = items
            .into_iter()
            .filter(|(id, _)| !id.trim().is_empty())
            .take(cap)
            .collect();
        // High 队列为 LIFO 栈，倒序压入保证索引靠前项优先出栈；Medium/Low 为 FIFO，正序压入让临近视口项最先出队
        let ordered: Vec<_> = if matches!(priority, ThumbPriority::High) {
            capped.into_iter().rev().collect()
        } else {
            capped
        };

        let mut submitted_ids = Vec::with_capacity(ordered.len());
        for (asset_id, known_file_hash) in ordered {
            let req = ThumbRequest {
                asset_id,
                source_path: PathBuf::new(),
                known_file_hash,
                bucket,
                tier,
                display_tier,
                priority,
                lod_max_edge: 0,
                requested_edge,
                cache_only: true,
            };
            if self.try_memory_hit(&req).is_some() {
                continue;
            }
            let engine = Arc::clone(self);
            let tid = self.scheduler.submit(priority, move |_tid, cancel| {
                let _ = engine.resolve_blocking(&req, cancel);
            });
            submitted_ids.push(tid);
        }
        let count = submitted_ids.len();
        if replace_group > 0 && !submitted_ids.is_empty() {
            self.prewarm_groups.lock().insert(replace_group, submitted_ids);
        }
        count
    }

    /// 立即置位指定任务的原子取消令牌（在出队 / 解码前 / 缩放前 3 个检查点生效，并同步取消已移交重型队列的任务）。
    pub fn cancel(&self, task_id: u64) -> bool {
        let primary = self.scheduler.cancel(task_id);
        let handed = {
            let mut map = self.handoff_cancels.lock();
            match map.entry(task_id) {
                std::collections::hash_map::Entry::Occupied(mut occ) => match occ.get_mut() {
                    HandoffState::Pending { heavy_cancel, cancelled } => {
                        *cancelled = true;
                        heavy_cancel.store(true, Ordering::Release);
                        return true;
                    }
                    HandoffState::Submitted { .. } => match occ.remove() {
                        HandoffState::Submitted { heavy_id, heavy_cancel } => {
                            Some((heavy_id, heavy_cancel))
                        }
                        HandoffState::Pending { .. } => None,
                    },
                },
                std::collections::hash_map::Entry::Vacant(_) => None,
            }
        };
        if let Some((heavy_id, heavy_cancel)) = handed {
            let h = self.heavy_scheduler.cancel(heavy_id);
            heavy_cancel.store(true, Ordering::Release);
            return primary || h;
        }
        primary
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

        // 快滚 cache_only 请求直接走零阻塞缓存查询，严禁加入 inflight_resolves 等待重型全图解码
        if req.cache_only {
            let start_gen = self.clear_fence.current();
            return self.resolve_cache_only(req, bucket, &mem_key, start_gen, cancel);
        }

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
        let start_gen = self.clear_fence.current();
        if req.cache_only {
            return self.resolve_cache_only(req, bucket, mem_key, start_gen, cancel);
        }

        let (cfg_tier, sync_dir) = {
            let cfg = self.config.read();
            (cfg.tier, cfg.sync_thumbs_dir.clone())
        };
        if req.lod_max_edge == 0 && req.tier == cfg_tier {
            self.observed_active_bucket.fetch_max(bucket, Ordering::Relaxed);
        }

        // NAS 共享库或 UNC 网络路径下，L1/L2/L2.5 命中免除远程 SMB stat()；
        // 但若请求携带有效 `known_file_hash` 且与本地 L1/L2 缓存的 `source_hash` 不一致，必须立即判定陈旧。
        let skip_eager_stat = sync_dir.is_some() || is_unc_path(&req.source_path);
        let req_known_hash = valid_known_hash(req.known_file_hash.as_deref());
        let mut lazy_mtime = LazyMtime::new(&req.source_path);

        // 1) L1 内存 LRU（`try_memory_hit` 内部已校验 `known_file_hash` 一致性）
        let mut stale_local_record = false;
        if let Some(hit) = self.try_memory_hit(req) {
            if skip_eager_stat || hit.pixels.file_mtime_ns == 0 {
                return Ok(hit);
            }
            match lazy_mtime.peek_ok() {
                Some(cur_mtime) if !mtime_matches(hit.pixels.file_mtime_ns, cur_mtime) => {
                    self.lru.invalidate_asset(&req.asset_id);
                    stale_local_record = true;
                }
                _ => return Ok(hit), // mtime 一致或原卷暂时离线时直接返回内存缓存
            }
        }

        // 路径 A：质量档静止高清 LOD 降采样（先检查本地 SSD 已有未裁切 Quality WebP 是否已满足 lod_max_edge，避免无谓回源重解原图）
        if req.lod_max_edge > 0 {
            if !stale_local_record {
                if let Some(rec) = self.index.get(&req.asset_id) {
                    let hash_ok = req_known_hash
                        .is_none_or(|kh| rec.source_hash.is_empty() || rec.source_hash == kh);
                    let (mtime_ok, effective_mtime) = if skip_eager_stat {
                        (true, rec.file_mtime_ns)
                    } else {
                        match lazy_mtime.peek_ok() {
                            Some(cur) => (mtime_matches(rec.file_mtime_ns, cur), cur),
                            None => (true, rec.file_mtime_ns),
                        }
                    };
                    if hash_ok
                        && mtime_ok
                        && rec.tier.is_quality()
                        && !rec.is_cropped
                        && rec.color_pipe_ver >= COLOR_PIPE_VERSION
                        && rec.thumb_width.max(rec.thumb_height) >= req.lod_max_edge
                    {
                        if let Some(pixels) =
                            self.try_decode_index_record(&rec, 0, effective_mtime, start_gen, cancel)
                        {
                            if pixels.width.max(pixels.height) >= req.lod_max_edge {
                                let now = now_ms();
                                let _ = self.clear_fence.run_if_current(start_gen, || {
                                    self.index.touch_accessed(&req.asset_id, now);
                                    self.lru.insert(mem_key.clone(), Arc::clone(&pixels));
                                });
                                return Ok(ThumbResolveOutput {
                                    pixels,
                                    from_cache: true,
                                    upgrade_pending: false,
                                });
                            }
                        }
                    } else if !skip_eager_stat && lazy_mtime.peek_ok().is_some() && !mtime_ok {
                        stale_local_record = true;
                    }
                }
            }
            let file_mtime_ns = lazy_mtime.require_or_classify()?;
            let _permit = self.decode_gate.acquire_foreground(cancel)?;
            let pixels = generate_lod_pixels(
                &req.source_path,
                (!stale_local_record).then_some(req_known_hash).flatten(),
                req.lod_max_edge,
                bucket,
                file_mtime_ns,
                cancel,
            )?;
            let _ = self.clear_fence.run_if_current(start_gen, || {
                self.lru.insert(mem_key.clone(), Arc::clone(&pixels));
            });
            return Ok(ThumbResolveOutput { pixels, from_cache: false, upgrade_pending: false });
        }

        // 路径 B：L2 SQLite `thumb_cache` 元数据
        let now = now_ms();
        if let Some(rec) = self.index.get(&req.asset_id) {
            let hash_ok = req_known_hash.is_none_or(|kh| rec.source_hash == kh);
            let (mtime_ok, effective_mtime, source_online) = if skip_eager_stat {
                (true, rec.file_mtime_ns, true)
            } else {
                match lazy_mtime.peek_ok() {
                    Some(cur) => (mtime_matches(rec.file_mtime_ns, cur), cur, true),
                    None => (true, rec.file_mtime_ns, false),
                }
            };
            if hash_ok && mtime_ok && !rec.source_hash.is_empty() {
                let decode_edge =
                    effective_decode_edge(bucket, rec.bucket_size, req.requested_edge);
                if let Some(pixels) =
                    self.try_decode_index_record(&rec, decode_edge, effective_mtime, start_gen, cancel)
                {
                    let _ = self.clear_fence.run_if_current(start_gen, || {
                        self.index.touch_accessed(&req.asset_id, now);
                    });
                    return Ok(self.finish_or_upgrade(
                        req,
                        bucket,
                        rec.bucket_size,
                        rec.tier,
                        rec.color_pipe_ver,
                        effective_mtime,
                        source_online,
                        mem_key,
                        pixels,
                        start_gen,
                    ));
                }
            } else if !skip_eager_stat && source_online && !mtime_ok {
                // 确认源文件 mtime 已外部变更：严禁再回退到旧 known_file_hash 污染缓存
                stale_local_record = true;
            }
        }

        // 路径 B2：已知 file_hash 探测本机 SSD 桶缓存与 NAS L2.5 共享缓存（免读原图）
        if !stale_local_record {
            if let Some(known_hash) = valid_known_hash(req.known_file_hash.as_deref()) {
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
                    start_gen,
                    cancel,
                ) {
                    return Ok(hit);
                }
            }
        }

        // 路径 C：缓存未命中或原文件已变更 -> 受原图解码闸门限流，解码原图生成缩略图（若缺元数据则单遍顺手提取并异步回写）
        let file_mtime_ns = lazy_mtime.require_or_classify()?;
        let fresh_known_hash =
            (!stale_local_record).then(|| valid_known_hash(req.known_file_hash.as_deref())).flatten();
        let enrich_db = self.wants_enrichment_for(&req.asset_id, fresh_known_hash);
        let mut gen = {
            let _permit = if matches!(req.priority, ThumbPriority::Low) {
                self.decode_gate.acquire_background(cancel)?
            } else {
                self.decode_gate.acquire_foreground(cancel)?
            };
            generate_thumb_pixels(
                &req.source_path,
                fresh_known_hash,
                enrich_db.as_ref().map(|_| req.asset_id.as_str()),
                &self.cache,
                Some(&self.index),
                bucket,
                req.tier,
                req.display_tier,
                req.requested_edge,
                file_mtime_ns,
                stale_local_record,
                Some((&self.clear_fence, start_gen)),
                cancel,
            )?
        };
        let enrichment = gen.enrichment.take();
        self.persist_generated_thumb(
            &req.asset_id,
            bucket,
            req.tier,
            file_mtime_ns,
            now,
            sync_dir,
            false,
            stale_local_record,
            start_gen,
            &mut gen,
        );
        let _ = self.clear_fence.run_if_current(start_gen, || {
            self.lru.insert(mem_key.clone(), Arc::clone(&gen.pixels));
        });
        if let (Some(db_path), Some(payload)) = (enrich_db, enrichment) {
            self.enrich_writer.enqueue(
                EnrichWriteJob {
                    db_path,
                    asset_key: req.asset_id.clone(),
                    bucket,
                    tier: req.tier,
                    thumb_width: gen.disk_width,
                    thumb_height: gen.disk_height,
                    is_cropped: gen.pixels.is_cropped,
                    observed_mtime_ms: file_mtime_ns / 1_000_000,
                    payload,
                },
                &self.unenriched_ids,
                &self.upgrade_listener,
            );
        }
        Ok(ThumbResolveOutput { pixels: gen.pixels, from_cache: false, upgrade_pending: false })
    }

    /// 高速滚动专用缓存只读通道：仅查内存 LRU 与本机 SSD WebP 缓存，彻底规避原图解码与远程 stat。
    fn resolve_cache_only(
        &self,
        req: &ThumbRequest,
        bucket: u32,
        mem_key: &ThumbMemKey,
        start_gen: u64,
        cancel: &AtomicBool,
    ) -> MiaoResult<ThumbResolveOutput> {
        check_cancelled(cancel)?;
        if let Some(hit) = self.try_memory_hit(req) {
            return Ok(hit);
        }
        let req_known_hash = valid_known_hash(req.known_file_hash.as_deref());
        if let Some(rec) = self.index.get(&req.asset_id) {
            let hash_ok = req_known_hash.is_none_or(|kh| rec.source_hash == kh);
            if hash_ok {
                let decode_edge =
                    effective_decode_edge(bucket, rec.bucket_size, req.requested_edge);
                if let Some(pixels) = self.try_decode_index_record(
                    &rec,
                    decode_edge,
                    rec.file_mtime_ns,
                    start_gen,
                    cancel,
                ) {
                    let exact = rec.bucket_size >= bucket
                        && rec.tier >= req.tier
                        && rec.color_pipe_ver >= COLOR_PIPE_VERSION;
                    return Ok(self.finish_cache_hit(pixels, mem_key, exact, !exact, start_gen));
                }
            }
        }
        if let Some(known_hash) = valid_known_hash(req.known_file_hash.as_deref()) {
            if let Some((found_bucket, local_path, webp_bytes)) =
                self.cache.find_best_thumb(known_hash, bucket)
            {
                let b = normalize_storage_bucket(found_bucket);
                let found_tier = infer_shared_tier_for(b, req.display_tier);
                let shared_webp: Arc<[u8]> = Arc::from(webp_bytes.into_boxed_slice());
                let _ = self.clear_fence.run_if_current(start_gen, || {
                    self.webp_lru.insert(b, known_hash, Arc::clone(&shared_webp));
                });
                let decode_edge = effective_decode_edge(bucket, b, req.requested_edge);
                if let Ok(pixels) = decode_cached_webp_to_pixels(
                    &shared_webp,
                    local_path,
                    known_hash.to_string(),
                    b,
                    found_tier,
                    false,
                    decode_edge,
                    0,
                    cancel,
                ) {
                    let exact = b >= bucket && found_tier >= req.tier;
                    return Ok(self.finish_cache_hit(pixels, mem_key, exact, !exact, start_gen));
                }
            }
        }
        Err(MiaoError::Cancelled("高速滚动仅读取本地已缓存缩略图".into()))
    }

    fn try_decode_index_record(
        &self,
        rec: &ThumbCacheRecord,
        requested_edge: u32,
        file_mtime_ns: i64,
        start_gen: u64,
        cancel: &AtomicBool,
    ) -> Option<Arc<CachedThumbPixels>> {
        if rec.source_hash.is_empty() {
            return None;
        }
        let webp_bytes = self.read_bucket_thumb_cached(rec.bucket_size, &rec.source_hash, start_gen)?;
        let cache_path = self.cache.bucket_thumb_path(rec.bucket_size, &rec.source_hash).ok()?;
        decode_cached_webp_to_pixels(
            &webp_bytes,
            cache_path,
            rec.source_hash.clone(),
            rec.bucket_size,
            rec.tier,
            rec.is_cropped,
            requested_edge,
            file_mtime_ns,
            cancel,
        )
        .ok()
    }

    fn finish_cache_hit(
        &self,
        pixels: Arc<CachedThumbPixels>,
        mem_key: &ThumbMemKey,
        insert_lru: bool,
        upgrade_pending: bool,
        start_gen: u64,
    ) -> ThumbResolveOutput {
        if insert_lru {
            let _ = self.clear_fence.run_if_current(start_gen, || {
                self.lru.insert(mem_key.clone(), Arc::clone(&pixels));
            });
        }
        ThumbResolveOutput { pixels, from_cache: true, upgrade_pending }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_or_upgrade(
        self: &Arc<Self>,
        req: &ThumbRequest,
        target_bucket: u32,
        found_bucket: u32,
        found_tier: ThumbTier,
        found_color_ver: u8,
        file_mtime_ns: i64,
        source_online: bool,
        mem_key: &ThumbMemKey,
        pixels: Arc<CachedThumbPixels>,
        start_gen: u64,
    ) -> ThumbResolveOutput {
        if (found_bucket >= target_bucket
            && found_tier >= req.tier
            && found_color_ver >= COLOR_PIPE_VERSION)
            || !source_online
        {
            return self.finish_cache_hit(pixels, mem_key, true, false, start_gen);
        }
        // 命中旧规格或旧色彩管线缩略图：立刻回传占位图，同时投递低优后台懒升级（§3.2）
        if self.clear_fence.current() == start_gen {
            self.schedule_lazy_upgrade(req, target_bucket, file_mtime_ns);
        }
        self.finish_cache_hit(pixels, mem_key, false, true, start_gen)
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_generated_thumb(
        self: &Arc<Self>,
        asset_id: &str,
        bucket: u32,
        tier: ThumbTier,
        file_mtime_ns: i64,
        now: i64,
        sync_dir: Option<PathBuf>,
        overwrite_shared: bool,
        remove_if_skipped: bool,
        start_gen: u64,
        gen: &mut GeneratedThumb,
    ) {
        if let Some(byte_size) = gen.persisted_bytes {
            let committed = self
                .clear_fence
                .run_if_current(start_gen, || {
                    let _ = self.index.upsert_with_gc_and_bytes(
                        &self.cache,
                        &ThumbCacheRecord {
                            asset_id: asset_id.to_string(),
                            file_mtime_ns,
                            bucket_size: bucket,
                            tier,
                            thumb_width: gen.disk_width,
                            thumb_height: gen.disk_height,
                            is_cropped: gen.pixels.is_cropped,
                            byte_size,
                            last_accessed_at: now,
                            source_hash: gen.pixels.source_hash.clone(),
                            color_pipe_ver: COLOR_PIPE_VERSION,
                        },
                        gen.webp_bytes.as_deref(),
                    );
                })
                .is_some();
            if !committed {
                return;
            }
            if let Some(bytes) = gen.webp_bytes.as_deref() {
                let _ = self.clear_fence.run_if_current(start_gen, || {
                    self.webp_lru.insert(bucket, &gen.pixels.source_hash, Arc::from(bytes));
                });
            }
            self.maybe_schedule_quota_eviction();
            if let (Some(dir), Some(webp_bytes)) = (sync_dir, gen.webp_bytes.take()) {
                self.schedule_shared_upload(
                    dir,
                    bucket,
                    tier,
                    gen.pixels.source_hash.clone(),
                    webp_bytes,
                    overwrite_shared,
                );
            }
        } else if remove_if_skipped {
            // 小图直通跳过不再保留过期索引行，杜绝死循环/重复懒升级
            let _ = self.clear_fence.run_if_current(start_gen, || {
                self.index.remove(asset_id);
            });
        }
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
        start_gen: u64,
        cancel: &AtomicBool,
    ) -> Option<ThumbResolveOutput> {
        let (found_bucket, found_tier, local_path, webp_bytes, from_nas) =
            if let Some((found_bucket, local_path, webp_bytes)) =
                self.cache.find_best_thumb(known_hash, target_bucket)
            {
                let b = normalize_storage_bucket(found_bucket);
                (b, infer_shared_tier_for(b, req.display_tier), local_path, webp_bytes, false)
            } else {
                let h = try_hydrate_from_shared_cache(
                    &self.cache,
                    sync_dir?,
                    known_hash,
                    req.display_tier,
                    Some(target_bucket),
                    Some((&self.clear_fence, start_gen)),
                )?;
                (h.bucket, h.tier, h.local_path, h.webp_bytes, true)
            };

        let byte_size = webp_bytes.len() as u64;
        let shared_webp: Arc<[u8]> = Arc::from(webp_bytes.into_boxed_slice());
        let _ = self.clear_fence.run_if_current(start_gen, || {
            self.webp_lru.insert(found_bucket, known_hash, Arc::clone(&shared_webp));
        });
        let decode_edge = effective_decode_edge(target_bucket, found_bucket, req.requested_edge);
        let pixels = decode_cached_webp_to_pixels(
            &shared_webp,
            local_path,
            known_hash.to_string(),
            found_bucket,
            found_tier,
            false,
            decode_edge,
            file_mtime_ns,
            cancel,
        )
        .ok()?;

        if source_online {
            let _ = self.clear_fence.run_if_current(start_gen, || {
                let _ = self.index.upsert_with_gc_and_bytes(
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
                        color_pipe_ver: COLOR_PIPE_VERSION,
                    },
                    Some(&shared_webp),
                );
            });
        }
        if from_nas && self.clear_fence.current() == start_gen {
            self.shared_counters.nas_hydrated.fetch_add(1, Ordering::Relaxed);
            self.maybe_schedule_quota_eviction();
        }
        Some(self.finish_or_upgrade(
            req,
            target_bucket,
            found_bucket,
            found_tier,
            COLOR_PIPE_VERSION,
            file_mtime_ns,
            source_online,
            mem_key,
            pixels,
            start_gen,
        ))
    }

    /// 异步低优先级回传新生成的 WebP 到 NAS 共享目录（独立单线程 I/O 队列，不占解码工作线程，只读权限静默跳过）。
    fn schedule_shared_upload(
        self: &Arc<Self>,
        sync_dir: PathBuf,
        bucket: u32,
        tier: ThumbTier,
        source_hash: String,
        webp_bytes: Vec<u8>,
        overwrite_same_bucket: bool,
    ) {
        self.upload_worker.enqueue(
            SharedUploadJob {
                sync_dir,
                bucket,
                tier,
                source_hash,
                webp_bytes,
                overwrite_same_bucket,
            },
            &self.shared_counters,
        );
    }

    fn replace_bg_slot(
        &self,
        slot: &Mutex<Option<PrewarmHandleSlot>>,
        make_next: impl FnOnce() -> Option<PrewarmHandleSlot>,
    ) {
        let mut guard = slot.lock();
        if let Some((prev_cancel, prev_handle)) = guard.take() {
            prev_cancel.store(true, Ordering::Release);
            self.retire_prewarm_handle(prev_handle);
        }
        *guard = make_next();
    }

    /// 启动受本地 SSD 配额（70%）约束的后台低并发 NAS 共享缩略图预热（非阻塞取消旧任务，绝不阻塞 GUI 主线程）。
    pub fn start_nas_prewarm(self: &Arc<Self>, db_path: PathBuf, sync_dir: PathBuf) {
        let (disk_quota_mb, display_tier) = {
            let cfg = self.config.read();
            (cfg.disk_quota_mb, cfg.display_tier)
        };
        let weak_engine = Arc::downgrade(self);
        let should_yield: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
            weak_engine
                .upgrade()
                .is_some_and(|eng| eng.should_yield_background())
        });
        self.replace_bg_slot(&self.prewarm_slot, || {
            Some(spawn_nas_prewarm(
                db_path,
                sync_dir,
                self.cache.clone(),
                Arc::clone(&self.index),
                Arc::clone(&self.shared_counters),
                Arc::clone(&self.clear_fence),
                disk_quota_mb,
                display_tier,
                should_yield,
            ))
        });
    }

    /// 非阻塞置位取消正在运行的后台 NAS 缩略图预热线程（句柄延后至 `shutdown` 回收）。
    pub fn cancel_nas_prewarm(&self) {
        self.replace_bg_slot(&self.prewarm_slot, || None);
    }

    /// 启动单线程低优先级后台缩略图预生成（非阻塞取消旧任务，绝不污染内存 LRU）。
    pub fn start_bg_pregen(self: &Arc<Self>, db_path: PathBuf, bucket: u32) {
        self.replace_bg_slot(&self.bg_pregen_slot, || {
            Some(spawn_bg_pregen(
                Arc::downgrade(self),
                Arc::clone(&self.bg_pregen_counters),
                db_path,
                bucket,
            ))
        });
    }

    /// 非阻塞取消正在运行的后台缩略图预生成线程（句柄延后至 `shutdown` 回收）。
    pub fn cancel_bg_pregen(&self) {
        self.replace_bg_slot(&self.bg_pregen_slot, || None);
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
        if !self.inflight_upgrades.lock().insert(dedup_key.clone()) {
            return;
        }
        let (engine, asset_id, source_path) =
            (Arc::clone(self), req.asset_id.clone(), req.source_path.clone());
        let (tier, display_tier, requested_edge) = (req.tier, req.display_tier, req.requested_edge);
        let start_gen = self.clear_fence.current();

        self.heavy_scheduler.submit(ThumbPriority::Low, move |_tid, cancel| {
            let _guard = HashSetGuard { set: &engine.inflight_upgrades, key: Some(dedup_key) };
            let paused = || {
                cancel.load(Ordering::Relaxed)
                    || engine.fast_scrolling.load(Ordering::Relaxed)
                    || engine.clear_fence.current() != start_gen
            };
            if paused() {
                return;
            }
            let file_mtime_ns = read_mtime_ns(&source_path).unwrap_or(fallback_mtime_ns);
            if paused() {
                return;
            }
            let sync_dir = engine.config.read().sync_thumbs_dir.clone();
            let enrich_db = engine.wants_enrichment_for(&asset_id, None);
            let result = match engine.decode_gate.acquire_background(cancel) {
                Ok(_permit) => {
                    if engine.fast_scrolling.load(Ordering::Relaxed)
                        || engine.clear_fence.current() != start_gen
                    {
                        return;
                    }
                    generate_thumb_pixels(
                        &source_path,
                        None,
                        enrich_db.as_ref().map(|_| asset_id.as_str()),
                        &engine.cache,
                        Some(&engine.index),
                        target_bucket,
                        tier,
                        display_tier,
                        requested_edge,
                        file_mtime_ns,
                        true,
                        Some((&engine.clear_fence, start_gen)),
                        cancel,
                    )
                }
                Err(e) => Err(e),
            };
            if cancel.load(Ordering::Relaxed) || engine.clear_fence.current() != start_gen {
                return;
            }
            if let Ok(mut gen) = result {
                let enrichment = gen.enrichment.take();
                engine.persist_generated_thumb(
                    &asset_id,
                    target_bucket,
                    tier,
                    file_mtime_ns,
                    now_ms(),
                    sync_dir,
                    true,
                    true,
                    start_gen,
                    &mut gen,
                );
                let inserted = engine
                    .clear_fence
                    .run_if_current(start_gen, || {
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
                    })
                    .is_some();
                if let (Some(db_path), Some(payload)) = (enrich_db, enrichment) {
                    engine.enrich_writer.enqueue(
                        EnrichWriteJob {
                            db_path,
                            asset_key: asset_id.clone(),
                            bucket: target_bucket,
                            tier,
                            thumb_width: gen.disk_width,
                            thumb_height: gen.disk_height,
                            is_cropped: gen.pixels.is_cropped,
                            observed_mtime_ms: file_mtime_ns / 1_000_000,
                            payload,
                        },
                        &engine.unenriched_ids,
                        &engine.upgrade_listener,
                    );
                }
                if inserted {
                    engine.emit_upgrade_event(ThumbUpgradeEvent {
                        asset_id,
                        bucket: target_bucket,
                        tier,
                        thumb_width: gen.disk_width,
                        thumb_height: gen.disk_height,
                        is_cropped: gen.pixels.is_cropped,
                        natural_width: gen.pixels.natural_width,
                        natural_height: gen.pixels.natural_height,
                        file_hash: gen.pixels.source_hash.clone(),
                        dims_updated: false,
                        visual_upgrade: true,
                    });
                }
            }
        });
    }

    fn maybe_schedule_quota_eviction(self: &Arc<Self>) {
        let quota_bytes = self.config.read().disk_quota_mb.saturating_mul(1024 * 1024);
        if quota_bytes == 0 || self.index.disk_stats().total_bytes <= quota_bytes {
            return;
        }
        if self.evict_scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let engine = Arc::clone(self);
        self.scheduler.submit(ThumbPriority::Low, move |_tid, cancel| {
            let _flag_guard = AtomicFlagGuard(&engine.evict_scheduled);
            if !cancel.load(Ordering::Relaxed) {
                let live_quota = engine.config.read().disk_quota_mb;
                let _ = engine.evict_to_quota(live_quota);
            }
        });
    }

    /// 按指定磁盘配额（MB）立即执行一次磁盘 LRU 淘汰。
    pub fn evict_to_quota(&self, quota_mb: u64) -> MiaoResult<EvictReport> {
        let _fence = self.clear_fence.read_lock();
        let active_bucket = self.active_bucket();
        let tier = self.config.read().tier;
        self.index.evict_to_quota(
            &self.cache,
            quota_mb.saturating_mul(1024 * 1024),
            active_bucket,
            tier,
        )
    }

    /// 用户手动清空全部本地缩略图缓存（先停预热与预生成，递增世代屏障等待在途写操作退出后再清内存 LRU + 磁盘 `thumbs/` + SQLite 表）。
    pub fn clear_all(&self) -> MiaoResult<()> {
        self.cancel_nas_prewarm();
        self.cancel_bg_pregen();
        let _fence = self.clear_fence.begin_clear();
        self.lru.clear();
        self.webp_lru.clear();
        self.index.clear_all()?;
        let thumbs_dir = self.cache.root().join("thumbs");
        if thumbs_dir.exists() {
            let _ = fs::remove_dir_all(&thumbs_dir);
        }
        Ok(())
    }

    /// 失效单个素材的内存（同时覆盖裸 `id` 与 `"asset/{id}"` 键）与索引记录，并回收无引用磁盘 WebP 与 L1B WebP 缓存。
    pub fn invalidate_asset(&self, asset_id: &str) {
        self.lru.invalidate_asset(asset_id);
        if let Some((_, hash)) = self.index.remove_with_gc(&self.cache, asset_id) {
            self.webp_lru.invalidate_hash(&hash);
        }
        if !asset_id.contains('/') && !asset_id.is_empty() {
            let prefixed = format!("asset/{asset_id}");
            self.lru.invalidate_asset(&prefixed);
            if let Some((_, hash)) = self.index.remove_with_gc(&self.cache, &prefixed) {
                self.webp_lru.invalidate_hash(&hash);
            }
        }
    }

    /// 按内容哈希显式失效 L1B 压缩 WebP 内存缓存。
    pub fn invalidate_source_hash(&self, source_hash: &str) {
        self.webp_lru.invalidate_hash(source_hash);
    }

    /// 色彩配置切换后平滑失效色彩管线：清空内存 LRU 并将磁盘索引标记为旧版以便后台懒刷新。
    pub fn invalidate_color_pipeline(&self) -> MiaoResult<()> {
        self.lru.clear();
        self.webp_lru.clear();
        self.index.mark_color_pipeline_stale()
    }

    /// 主动收缩内存 LRU 占用至 `target_bytes` 以下（保留额定上限不变，供闲置/切库/关闭大图后回收内存）。
    pub fn trim_memory(&self, target_bytes: usize) -> ThumbMemoryStats {
        self.lru.trim_to_bytes(target_bytes);
        let webp_target = if target_bytes == 0 {
            0
        } else {
            (target_bytes / 3).min(8 * 1024 * 1024)
        };
        self.webp_lru.trim_to_bytes(webp_target);
        self.lru.stats()
    }

    pub fn stats(&self) -> ThumbEngineStats {
        let cfg = self.config.read();
        let mut sched = self.scheduler.stats();
        let heavy = self.heavy_scheduler.stats();
        sched.pending_high = sched.pending_high.saturating_add(heavy.pending_high);
        sched.pending_medium = sched.pending_medium.saturating_add(heavy.pending_medium);
        sched.pending_low = sched.pending_low.saturating_add(heavy.pending_low);
        sched.active_low = sched.active_low.saturating_add(heavy.active_low);
        ThumbEngineStats {
            disk: self.index.disk_stats(),
            disk_quota_mb: cfg.disk_quota_mb,
            memory: self.lru.stats(),
            scheduler: sched,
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
        self.prewarm_groups.lock().clear();
        let retired = std::mem::take(&mut *self.retired_prewarms.lock());
        for h in retired {
            let _ = h.join();
        }
        self.upload_worker.shutdown();
        self.enrich_writer.shutdown();
        self.scheduler.shutdown();
        self.heavy_scheduler.shutdown();
        self.handoff_cancels.lock().clear();
        self.index.flush_touches();
    }
}

#[inline]
fn valid_known_hash(h: Option<&str>) -> Option<&str> {
    h.map(str::trim).filter(|s| s.len() >= 8)
}

/// 当请求的像素桶低于磁盘已有 WebP 桶（如质量档切性能档 768→512 且 `requested_edge == 0`）时，
/// 仍按目标桶在 libwebp 解码期直接缩放，避免无谓解码高分辨率 RGBA8 缓冲浪费内存。
#[inline]
fn effective_decode_edge(requested_bucket: u32, found_bucket: u32, requested_edge: u32) -> u32 {
    if requested_edge > 0 {
        requested_edge.min(requested_bucket)
    } else if found_bucket > requested_bucket {
        requested_bucket
    } else {
        0
    }
}

/// 比较磁盘索引记录的 `mtime_ns` 与当前文件 `mtime_ns`（兼容整毫秒时间戳与 NTFS 100ns 精度双向对比）。
#[inline]
pub(crate) fn mtime_matches(recorded_ns: i64, current_ns: i64) -> bool {
    if recorded_ns == current_ns {
        return true;
    }
    ((recorded_ns > 0 && recorded_ns % 1_000_000 == 0)
        || (current_ns > 0 && current_ns % 1_000_000 == 0))
        && (recorded_ns / 1_000_000) == (current_ns / 1_000_000)
}

/// 惰性单次 `stat()` 缓存：确保一次解析流程至多只触发一次文件系统元数据读取。
struct LazyMtime<'a> {
    path: &'a Path,
    cached: Option<MiaoResult<i64>>,
}

impl<'a> LazyMtime<'a> {
    fn new(path: &'a Path) -> Self {
        Self { path, cached: None }
    }

    fn peek_ok(&mut self) -> Option<i64> {
        let cached = self.cached.get_or_insert_with(|| read_mtime_ns(self.path));
        cached.as_ref().ok().copied()
    }

    fn require_or_classify(&mut self) -> MiaoResult<i64> {
        self.cached
            .take()
            .unwrap_or_else(|| read_mtime_ns(self.path))
            .map_err(|e| classify_missing_source(self.path, e))
    }
}

/// 判断路径是否为 UNC / SMB 网络路径（Windows `\\server\share` 或 `\\?\UNC\...`）。
pub(crate) fn is_unc_path(path: &Path) -> bool {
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
    let ns = fs::metadata(path)?
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    Ok(ns)
}

#[cfg(test)]
#[path = "thumb_engine_tests.rs"]
mod tests;
