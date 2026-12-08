//! 缩略图系统总控引擎 FFI 桥接（多级 LIFO 调度 + 原子取消 + 预乘 Alpha 零拷贝 + 懒升级回调）。
//!
//! 按 `cache_root` 维护独立的 `Arc<ThumbEngine>` 实例，既保证桌面主程序全局共享单池，
//! 又确保多线程单元测试各自隔离临时缓存目录互不干扰。

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use miaopic_core::media::{
    DisplayTier, ThumbEngine, ThumbEngineConfig, ThumbPriority, ThumbRequest, ThumbResolveOutput,
    ThumbTier, ThumbUpgradeEvent, DEFAULT_DISK_QUOTA_MB,
};
use serde::{Deserialize, Serialize};

use crate::error::{
    ffi_catch_unwind, into_c_string, MiaoFfiErrorCode, MiaoFfiResult,
};
use crate::media::MiaoFfiImageResult;
use crate::runtime::MiaoFfiEventCallback;

/// 异步缩略图请求入参（C ABI 稳定布局）。
#[repr(C)]
pub struct MiaoFfiThumbRequest {
    pub asset_id: *const c_char,
    pub source_path: *const c_char,
    pub cache_root: *const c_char,
    /// 可选已知原图 BLAKE3 哈希（NAS 协作模式用于直接命中 L2.5 共享缩略图，传空则按需现算）
    pub known_file_hash: *const c_char,
    /// 目标像素桶（384 / 512 / 768 / 1024）
    pub bucket: u32,
    /// `0 = Speed`，`1 = Quality`
    pub tier: u8,
    /// `0 = S`，`1 = M`，`2 = L`，`3 = XL`
    pub display_tier: u8,
    /// `0 = High (LIFO)`，`1 = Medium (FIFO)`，`2 = Low`
    pub priority: u8,
    /// `0` 为常规缩略图；`> 0` 为质量档静止高清 LOD 目标物理长边
    pub lod_max_edge: u32,
    /// 可选 QML 离散 `sourceSize`（如 256px 胶片条）
    pub requested_edge: u32,
    /// 若为 `true`（高速滚动期），仅允许读内存 LRU 或本机 SSD 已有 WebP 缓存，绝不读取原图解码
    pub cache_only: bool,
}

/// 异步缩略图完成回调（在 Rust 工作线程触发，所有权完整移交给 C++ 侧）。
pub type MiaoFfiThumbCallback = Option<
    extern "C" fn(task_id: u64, result: MiaoFfiImageResult, user_data: *mut c_void),
>;

#[derive(Clone, Copy)]
struct UpgradeCallbackSlot {
    cb: MiaoFfiEventCallback,
    user_data: usize,
}

struct ThumbRegistryState {
    engines: HashMap<PathBuf, Arc<ThumbEngine>>,
    default_config: ThumbEngineConfig,
    upgrade_cb: Option<UpgradeCallbackSlot>,
}

fn registry() -> &'static RwLock<ThumbRegistryState> {
    static REG: OnceLock<RwLock<ThumbRegistryState>> = OnceLock::new();
    REG.get_or_init(|| {
        RwLock::new(ThumbRegistryState {
            engines: HashMap::new(),
            default_config: ThumbEngineConfig::default(),
            upgrade_cb: None,
        })
    })
}

/// 仅串行化同目录首次 `ThumbEngine::new` 初始化，绝不阻塞热路径 `registry().read()`。
fn engine_init_lock() -> &'static Mutex<()> {
    static INIT: OnceLock<Mutex<()>> = OnceLock::new();
    INIT.get_or_init(|| Mutex::new(()))
}

fn get_existing_engine(cache_root: &Path) -> Option<Arc<ThumbEngine>> {
    let key = normalize_cache_key(cache_root);
    let reg = registry().read().unwrap_or_else(|p| p.into_inner());
    reg.engines.get(&key).cloned()
}

pub(crate) fn get_or_create_engine_for_cache(cache_root: &Path) -> Option<Arc<ThumbEngine>> {
    get_or_create_engine(cache_root).ok()
}

fn build_upgrade_listener(slot: UpgradeCallbackSlot) -> miaopic_core::media::thumb_engine::UpgradeListener {
    Arc::new(move |ev: ThumbUpgradeEvent| {
        let Some(func) = slot.cb else {
            return;
        };
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct UpgradePayload<'a> {
            asset_id: &'a str,
            bucket: u32,
            tier: &'a str,
            thumb_width: u32,
            thumb_height: u32,
            is_cropped: bool,
        }
        let payload = UpgradePayload {
            asset_id: &ev.asset_id,
            bucket: ev.bucket,
            tier: ev.tier.as_str(),
            thumb_width: ev.thumb_width,
            thumb_height: ev.thumb_height,
            is_cropped: ev.is_cropped,
        };
        if let Ok(json) = serde_json::to_string(&payload) {
            if let (Ok(ev_c), Ok(json_c)) = (CString::new("thumb:upgraded"), CString::new(json)) {
                func(ev_c.as_ptr(), json_c.as_ptr(), slot.user_data as *mut c_void);
            }
        }
    })
}

fn get_or_create_engine(cache_root: &Path) -> Result<Arc<ThumbEngine>, MiaoFfiResult> {
    let key = normalize_cache_key(cache_root);
    {
        let reg = registry().read().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = reg.engines.get(&key) {
            return Ok(Arc::clone(existing));
        }
    }
    let _init_guard = engine_init_lock().lock().unwrap_or_else(|p| p.into_inner());
    let (default_cfg, upgrade_cb) = {
        let reg = registry().read().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = reg.engines.get(&key) {
            return Ok(Arc::clone(existing));
        }
        (reg.default_config.clone(), reg.upgrade_cb)
    };
    let engine = ThumbEngine::new(&key, default_cfg)
        .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    if let Some(slot) = upgrade_cb {
        engine.set_upgrade_listener(Some(build_upgrade_listener(slot)));
    }
    let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
    reg.engines.insert(key, Arc::clone(&engine));
    Ok(engine)
}

/// 初始化或热更新缩略图引擎配置（切换性能档/质量档严禁清空既有缓存）。
pub(crate) unsafe fn configure_impl(
    cache_root: *const c_char,
    tier: u8,
    display_tier: u8,
    disk_quota_mb: u64,
    sync_thumbs_dir: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let sync_dir = match opt_path(sync_thumbs_dir, "sync_thumbs_dir") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let cfg = ThumbEngineConfig {
            tier: ThumbTier::from_u8(tier),
            display_tier: DisplayTier::from_u8(display_tier),
            max_dpr: 1.5,
            disk_quota_mb: if disk_quota_mb == 0 {
                DEFAULT_DISK_QUOTA_MB
            } else {
                disk_quota_mb
            },
            sync_thumbs_dir: sync_dir,
        };

        let key = normalize_cache_key(&root);
        let existing_eng = {
            let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
            reg.default_config = cfg.clone();
            reg.engines.get(&key).cloned()
        };
        if let Some(eng) = existing_eng {
            eng.reconfigure(cfg);
            return MiaoFfiResult::ok();
        }
        let _init_guard = engine_init_lock().lock().unwrap_or_else(|p| p.into_inner());
        let (recheck_eng, upgrade_cb) = {
            let reg = registry().read().unwrap_or_else(|p| p.into_inner());
            (reg.engines.get(&key).cloned(), reg.upgrade_cb)
        };
        if let Some(eng) = recheck_eng {
            eng.reconfigure(cfg);
            return MiaoFfiResult::ok();
        }
        match ThumbEngine::new(&key, cfg) {
            Ok(eng) => {
                if let Some(slot) = upgrade_cb {
                    eng.set_upgrade_listener(Some(build_upgrade_listener(slot)));
                }
                let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
                reg.engines.insert(key, eng);
                MiaoFfiResult::ok()
            }
            Err(e) => MiaoFfiResult::from_core_error(&e),
        }
    })
}

/// 注册全局 `thumb:upgraded` 懒升级回调（传 `None` 可安全解绑）。
pub(crate) unsafe fn set_upgrade_callback_impl(
    callback: MiaoFfiEventCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let slot = callback.map(|_| UpgradeCallbackSlot {
            cb: callback,
            user_data: user_data as usize,
        });
        let engines: Vec<Arc<ThumbEngine>> = {
            let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
            reg.upgrade_cb = slot;
            reg.engines.values().cloned().collect()
        };
        for eng in engines {
            eng.set_upgrade_listener(slot.map(build_upgrade_listener));
        }
        MiaoFfiResult::ok()
    })
}

/// 0ms 纯内存同步探测 Rust 内存 LRU，命中时零拷贝返回 `QImage::Format_RGBA8888_Premultiplied` 缓冲；
/// 未命中时返回 `status.code = Ok` 且 `rgba_ptr = null`（绝不在 GUI 主线程创建引擎、打开 SQLite 或派生线程池）。
pub(crate) unsafe fn try_mem_hit_impl(req: MiaoFfiThumbRequest) -> MiaoFfiImageResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let parsed = match parse_request(&req) {
            Ok(p) => p,
            Err(e) => return MiaoFfiImageResult::from_error(e),
        };
        let (cache_root, thumb_req) = parsed;
        let Some(engine) = get_existing_engine(&cache_root) else {
            return MiaoFfiImageResult::empty_miss();
        };
        match engine.try_memory_hit(&thumb_req) {
            Some(out) => pack_thumb_output(out),
            None => MiaoFfiImageResult::empty_miss(),
        }
    }));
    match inner {
        Ok(res) => res,
        Err(_) => MiaoFfiImageResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            "try_mem_hit 内部发生 panic",
        )),
    }
}

/// 向 Rust 多级 LIFO 调度器投递异步缩略图解码请求，返回任务 ID（0 表示参数错误并已同步回调）。
///
/// 全程零同步磁盘/网络 `exists()`，已包裹 `catch_unwind`，并通过 `submit_async_with_id` 消除 `task_id` 竞态。
pub(crate) unsafe fn submit_async_impl(
    req: MiaoFfiThumbRequest,
    callback: MiaoFfiThumbCallback,
    user_data: *mut c_void,
) -> u64 {
    let Some(cb) = callback else {
        return 0;
    };
    let ud = user_data as usize;
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (cache_root, thumb_req) = match parse_request(&req) {
            Ok(p) => p,
            Err(e) => {
                cb(0, MiaoFfiImageResult::from_error(e), ud as *mut c_void);
                return 0;
            }
        };
        let engine = match get_or_create_engine(&cache_root) {
            Ok(e) => e,
            Err(e) => {
                cb(0, MiaoFfiImageResult::from_error(e), ud as *mut c_void);
                return 0;
            }
        };

        engine.submit_async_with_id(thumb_req, move |tid, res| {
            let ffi_res = match res {
                Ok(out) => pack_thumb_output(out),
                Err(err) => MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err)),
            };
            cb(tid, ffi_res, ud as *mut c_void);
        })
    }));
    match inner {
        Ok(tid) => tid,
        Err(_) => {
            cb(
                0,
                MiaoFfiImageResult::from_error(MiaoFfiResult::err(
                    MiaoFfiErrorCode::Unknown,
                    "submit_async 内部发生 panic",
                )),
                ud as *mut c_void,
            );
            0
        }
    }
}

/// 置位指定异步缩略图任务的原子取消令牌（已包裹 `catch_unwind` 防跨 ABI panic）。
pub(crate) unsafe fn cancel_impl(cache_root: *const c_char, task_id: u64) -> bool {
    if task_id == 0 {
        return false;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Ok(root) = req_path(cache_root, "cache_root") else {
            return false;
        };
        get_existing_engine(&root).is_some_and(|eng| eng.cancel(task_id))
    }))
    .unwrap_or(false)
}

/// 失效单个素材在内存 LRU 与 SQLite `thumb_cache` 中的缓存记录。
pub(crate) unsafe fn invalidate_asset_impl(
    cache_root: *const c_char,
    asset_id: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let aid = match req_str(asset_id, "asset_id") {
            Ok(s) => s,
            Err(e) => return e,
        };
        invalidate_assets_for_cache(&root, &[aid]);
        MiaoFfiResult::ok()
    })
}

/// 供内部操作（如右键「重建缩略图」）批量失效内存 LRU 与 SQLite `thumb_cache` 记录。
pub(crate) fn invalidate_assets_for_cache(cache_root: &Path, asset_ids: &[String]) {
    if let Some(eng) = get_existing_engine(cache_root) {
        for aid in asset_ids {
            eng.invalidate_asset(aid);
            if !aid.starts_with("asset/") {
                eng.invalidate_asset(&format!("asset/{aid}"));
            }
        }
    }
}

/// 查询缩略图引擎全景统计（JSON）。
pub(crate) unsafe fn stats_impl(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let engine = match get_or_create_engine(&root) {
            Ok(e) => e,
            Err(e) => return e,
        };
        let st = engine.stats();
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct StatsPayload {
            file_count: u64,
            total_bytes: u64,
            disk_quota_mb: u64,
            memory_entries: usize,
            memory_bytes: usize,
            memory_budget_bytes: usize,
            worker_count: usize,
            pending_high: usize,
            pending_medium: usize,
            pending_low: usize,
            nas_hydrated: u64,
            nas_uploaded: u64,
            prewarm_active: bool,
            prewarm_done: u64,
            prewarm_total: u64,
            pregen_active: bool,
            pregen_paused: bool,
            pregen_quota_reached: bool,
            pregen_done: u64,
            pregen_generated: u64,
            pregen_total: u64,
            tier: &'static str,
            display_tier: &'static str,
        }
        let payload = StatsPayload {
            file_count: st.disk.file_count,
            total_bytes: st.disk.total_bytes,
            disk_quota_mb: st.disk_quota_mb,
            memory_entries: st.memory.entries,
            memory_bytes: st.memory.used_bytes,
            memory_budget_bytes: st.memory.max_bytes,
            worker_count: st.scheduler.worker_count,
            pending_high: st.scheduler.pending_high,
            pending_medium: st.scheduler.pending_medium,
            pending_low: st.scheduler.pending_low,
            nas_hydrated: st.shared.nas_hydrated,
            nas_uploaded: st.shared.nas_uploaded,
            prewarm_active: st.shared.prewarm_active,
            prewarm_done: st.shared.prewarm_done,
            prewarm_total: st.shared.prewarm_total,
            pregen_active: st.pregen.active,
            pregen_paused: st.pregen.paused,
            pregen_quota_reached: st.pregen.quota_reached,
            pregen_done: st.pregen.done,
            pregen_generated: st.pregen.generated,
            pregen_total: st.pregen.total,
            tier: st.tier.as_str(),
            display_tier: st.display_tier.as_str(),
        };
        match serde_json::to_string(&payload) {
            Ok(json) => MiaoFfiResult::ok_json(json),
            Err(e) => MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, format!("序列化失败: {e}")),
        }
    })
}

/// 立即按指定配额（MB）执行磁盘 LRU 清理。
pub(crate) unsafe fn evict_now_impl(cache_root: *const c_char, quota_mb: u64) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let engine = match get_or_create_engine(&root) {
            Ok(e) => e,
            Err(e) => return e,
        };
        match engine.evict_to_quota(quota_mb) {
            Ok(rep) => {
                let json = serde_json::json!({
                    "evictedFiles": rep.evicted_files,
                    "freedBytes": rep.freed_bytes,
                    "remainingBytes": rep.remaining_bytes,
                })
                .to_string();
                MiaoFfiResult::ok_json(json)
            }
            Err(e) => MiaoFfiResult::from_core_error(&e),
        }
    })
}

/// 用户主动清空全部本地缩略图缓存（内存 LRU + 磁盘 `thumbs/` + SQLite 表）。
pub(crate) unsafe fn clear_all_impl(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let engine = match get_or_create_engine(&root) {
            Ok(e) => e,
            Err(e) => return e,
        };
        match engine.clear_all() {
            Ok(()) => MiaoFfiResult::ok(),
            Err(e) => MiaoFfiResult::from_core_error(&e),
        }
    })
}

/// 启动受本机配额（70%）约束的后台低并发 NAS 共享缩略图预热。
pub(crate) unsafe fn start_nas_prewarm_impl(
    cache_root: *const c_char,
    db_path: *const c_char,
    nas_sync_dir: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let db = match req_path(db_path, "db_path") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let sync_dir = match req_path(nas_sync_dir, "nas_sync_dir") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let engine = match get_or_create_engine(&root) {
            Ok(e) => e,
            Err(e) => return e,
        };
        engine.start_nas_prewarm(db, sync_dir);
        MiaoFfiResult::ok()
    })
}

/// 取消正在运行的后台 NAS 共享缩略图预热。
pub(crate) unsafe fn cancel_nas_prewarm_impl(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        if let Some(eng) = get_existing_engine(&root) {
            eng.cancel_nas_prewarm();
        }
        MiaoFfiResult::ok()
    })
}

/// 启动单线程低优先级后台缩略图预生成（受 85% 磁盘配额约束，遇滚动与视口任务自动让行）。
pub(crate) unsafe fn start_bg_pregen_impl(
    cache_root: *const c_char,
    db_path: *const c_char,
    bucket: u32,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let db = match req_path(db_path, "db_path") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let engine = match get_or_create_engine(&root) {
            Ok(e) => e,
            Err(e) => return e,
        };
        engine.start_bg_pregen(db, bucket);
        MiaoFfiResult::ok()
    })
}

/// 取消正在运行的后台缩略图预生成线程（非阻塞）。
pub(crate) unsafe fn cancel_bg_pregen_impl(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        if let Some(eng) = get_existing_engine(&root) {
            eng.cancel_bg_pregen();
        }
        MiaoFfiResult::ok()
    })
}

/// 通知引擎当前画廊是否处于高速滚动状态（供后台预生成主动暂避让行）。
pub(crate) unsafe fn set_fast_scrolling_impl(
    cache_root: *const c_char,
    fast_scrolling: bool,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        if let Some(eng) = get_existing_engine(&root) {
            eng.set_fast_scrolling(fast_scrolling);
        }
        MiaoFfiResult::ok()
    })
}

/// 启动首屏零额外内存预热：仅将本机 SSD 已有 WebP 缓存并发解码至既有有界内存 LRU（上限 24 张，不读原图）。
pub(crate) unsafe fn prewarm_cached_batch_impl(
    cache_root: *const c_char,
    request_json: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct PrewarmItem {
            asset_id: String,
            #[serde(default)]
            file_hash: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct PrewarmBatchRequest {
            bucket: u32,
            #[serde(default = "default_quality_tier")]
            tier: u8,
            #[serde(default = "default_display_tier")]
            display_tier: u8,
            #[serde(default)]
            items: Vec<PrewarmItem>,
        }
        fn default_quality_tier() -> u8 {
            1
        }
        fn default_display_tier() -> u8 {
            2
        }

        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let raw_json = match req_str(request_json, "request_json") {
            Ok(s) => s,
            Err(e) => return e,
        };
        let parsed: PrewarmBatchRequest = match serde_json::from_str(&raw_json) {
            Ok(v) => v,
            Err(e) => {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    format!("预热请求 JSON 无效: {e}"),
                );
            }
        };
        let engine = match get_or_create_engine(&root) {
            Ok(e) => e,
            Err(e) => return e,
        };
        let pairs: Vec<(String, Option<String>)> = parsed
            .items
            .into_iter()
            .map(|it| {
                let hash = it
                    .file_hash
                    .map(|h| h.trim().to_string())
                    .filter(|h| !h.is_empty());
                (it.asset_id, hash)
            })
            .collect();
        let submitted = engine.prewarm_cached_batch(
            pairs,
            parsed.bucket,
            ThumbTier::from_u8(parsed.tier),
            DisplayTier::from_u8(parsed.display_tier),
        );
        MiaoFfiResult::ok_json(serde_json::json!({ "submitted": submitted }).to_string())
    })
}

/// 主动收缩指定缓存根目录的内存 LRU 占用至 `target_bytes` 以下（不新建引擎，供窗口最小化/闲置/关闭大图后回收内存）。
pub(crate) unsafe fn trim_memory_impl(
    cache_root: *const c_char,
    target_bytes: usize,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        // 同步收缩空闲 SQLite 连接池页缓存，向 OS 归还数据库页内存
        miaopic_core::db::pool::shrink_all();
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let Some(eng) = get_existing_engine(&root) else {
            return MiaoFfiResult::ok_json(
                r#"{"entries":0,"usedBytes":0,"maxBytes":0}"#.to_string(),
            );
        };
        let st = eng.trim_memory(target_bytes);
        let json = serde_json::json!({
            "entries": st.entries,
            "usedBytes": st.used_bytes,
            "maxBytes": st.max_bytes,
        })
        .to_string();
        MiaoFfiResult::ok_json(json)
    })
}

/// 释放并优雅关闭指定缓存根目录的缩略图引擎（切换素材库时调用，防止旧库引擎与 LRU 常驻泄漏）。
pub(crate) unsafe fn release_engine_impl(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let root = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(e) => return e,
        };
        let key = normalize_cache_key(&root);
        let removed = {
            let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
            reg.engines.remove(&key)
        };
        if let Some(eng) = removed {
            eng.set_upgrade_listener(None);
            eng.shutdown();
        }
        MiaoFfiResult::ok()
    })
}

/// 优雅关闭全部缩略图引擎工作池（应用退出前必调）。
pub(crate) fn shutdown_all_impl() -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        miaopic_core::db::pool::evict_all();
        let engines: Vec<Arc<ThumbEngine>> = {
            let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
            reg.upgrade_cb = None;
            reg.engines.drain().map(|(_, e)| e).collect()
        };
        for eng in engines {
            eng.set_upgrade_listener(None);
            eng.shutdown();
        }
        MiaoFfiResult::ok()
    })
}

fn pack_thumb_output(out: ThumbResolveOutput) -> MiaoFfiImageResult {
    let px = out.pixels;
    let arc_clone: Arc<[u8]> = Arc::clone(&px.rgba_premul);
    let rgba_ptr = arc_clone.as_ptr() as *mut u8;
    let rgba_len = arc_clone.len();
    let rgba_arc_ctx = Box::into_raw(Box::new(arc_clone)).cast::<c_void>();

    MiaoFfiImageResult {
        status: MiaoFfiResult::ok(),
        width: px.width,
        height: px.height,
        natural_width: px.natural_width,
        natural_height: px.natural_height,
        bit_depth: px.bit_depth,
        from_cache: out.from_cache,
        premultiplied: true,
        is_cropped: px.is_cropped,
        thumb_bucket: px.bucket,
        thumb_tier: px.tier.as_u8(),
        upgrade_pending: out.upgrade_pending,
        color_mode: into_c_string(&px.color_mode),
        cache_path: into_c_string(&px.cache_path.to_string_lossy()),
        source_hash: into_c_string(&px.source_hash),
        rgba_ptr,
        rgba_len,
        rgba_arc_ctx,
    }
}

unsafe fn parse_request(req: &MiaoFfiThumbRequest) -> Result<(PathBuf, ThumbRequest), MiaoFfiResult> {
    let asset_id = req_str(req.asset_id, "asset_id")?;
    let source_path = req_path(req.source_path, "source_path")?;
    let cache_root = req_path(req.cache_root, "cache_root")?;
    let known_file_hash = opt_str(req.known_file_hash, "known_file_hash")?;
    Ok((
        cache_root,
        ThumbRequest {
            asset_id,
            source_path,
            known_file_hash,
            bucket: req.bucket,
            tier: ThumbTier::from_u8(req.tier),
            display_tier: DisplayTier::from_u8(req.display_tier),
            priority: ThumbPriority::from_u8(req.priority),
            lod_max_edge: req.lod_max_edge,
            requested_edge: req.requested_edge,
            cache_only: req.cache_only,
        },
    ))
}

unsafe fn opt_str(ptr: *const c_char, name: &str) -> Result<Option<String>, MiaoFfiResult> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = std::ffi::CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不是合法 UTF-8"),
        )
    })?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

unsafe fn req_str(ptr: *const c_char, name: &str) -> Result<String, MiaoFfiResult> {
    if ptr.is_null() {
        return Err(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不能为空"),
        ));
    }
    let s = std::ffi::CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不是合法 UTF-8"),
        )
    })?;
    if s.trim().is_empty() {
        return Err(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不能为空字符串"),
        ));
    }
    Ok(s.to_string())
}

unsafe fn req_path(ptr: *const c_char, name: &str) -> Result<PathBuf, MiaoFfiResult> {
    req_str(ptr, name).map(PathBuf::from)
}

unsafe fn opt_path(ptr: *const c_char, name: &str) -> Result<Option<PathBuf>, MiaoFfiResult> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = std::ffi::CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不是合法 UTF-8"),
        )
    })?;
    if s.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(PathBuf::from(s)))
    }
}

fn normalize_cache_key(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let mut s = p.to_string_lossy().replace('/', "\\");
        while s.len() > 3 && s.ends_with('\\') {
            s.pop();
        }
        PathBuf::from(s.to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        let mut s = p.to_string_lossy().into_owned();
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        PathBuf::from(s)
    }
}
