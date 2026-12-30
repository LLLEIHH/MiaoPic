//! 缩略图系统总控引擎 FFI 桥接（多级 LIFO 调度 + 原子取消 + 预乘 Alpha 零拷贝 + 懒升级回调）。

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use miaopic_core::media::{
    DisplayTier, ThumbEngine, ThumbEngineConfig, ThumbPriority, ThumbRequest, ThumbResolveOutput,
    ThumbTier, ThumbUpgradeEvent, DEFAULT_DISK_QUOTA_MB,
};
use serde::Deserialize;

use crate::error::{into_c_string, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{ffi_try, json_ok, opt_cstr, opt_path, parse_req, req_cstr, req_path};
use crate::media::MiaoFfiImageResult;
use crate::runtime::MiaoFfiEventCallback;

#[repr(C)]
pub struct MiaoFfiThumbRequest {
    pub asset_id: *const c_char,
    pub source_path: *const c_char,
    pub cache_root: *const c_char,
    pub known_file_hash: *const c_char,
    pub bucket: u32,
    pub tier: u8,
    pub display_tier: u8,
    pub priority: u8,
    pub lod_max_edge: u32,
    pub requested_edge: u32,
    pub cache_only: bool,
}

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
    last_db_path: Option<PathBuf>,
    last_priority_folder_id: Option<String>,
    epoch: u64,
    shutdown_roots: HashSet<PathBuf>,
}

fn registry() -> &'static RwLock<ThumbRegistryState> {
    static REG: OnceLock<RwLock<ThumbRegistryState>> = OnceLock::new();
    REG.get_or_init(|| {
        RwLock::new(ThumbRegistryState {
            engines: HashMap::new(),
            default_config: ThumbEngineConfig::default(),
            upgrade_cb: None,
            last_db_path: None,
            last_priority_folder_id: None,
            epoch: 0,
            shutdown_roots: HashSet::new(),
        })
    })
}

fn engine_init_lock() -> &'static Mutex<()> {
    static INIT: OnceLock<Mutex<()>> = OnceLock::new();
    INIT.get_or_init(|| Mutex::new(()))
}

fn get_existing_engine(cache_root: &Path) -> Option<Arc<ThumbEngine>> {
    let key = normalize_cache_key(cache_root);
    registry().read().unwrap_or_else(|p| p.into_inner()).engines.get(&key).cloned()
}

pub(crate) fn get_or_create_engine_for_cache(cache_root: &Path) -> Option<Arc<ThumbEngine>> {
    get_or_create_engine(cache_root).ok()
}

fn build_upgrade_listener(slot: UpgradeCallbackSlot) -> miaopic_core::media::thumb_engine::UpgradeListener {
    Arc::new(move |ev: ThumbUpgradeEvent| {
        let Some(func) = slot.cb else { return };
        let json = serde_json::json!({
            "assetId": ev.asset_id,
            "bucket": ev.bucket,
            "tier": ev.tier.as_str(),
            "thumbWidth": ev.thumb_width,
            "thumbHeight": ev.thumb_height,
            "isCropped": ev.is_cropped,
            "naturalWidth": ev.natural_width,
            "naturalHeight": ev.natural_height,
            "fileHash": ev.file_hash,
            "dimsUpdated": ev.dims_updated,
            "visualUpgrade": ev.visual_upgrade,
        })
        .to_string();
        if let (Ok(ev_c), Ok(json_c)) = (CString::new("thumb:upgraded"), CString::new(json)) {
            func(ev_c.as_ptr(), json_c.as_ptr(), slot.user_data as *mut c_void);
        }
    })
}

fn insert_new_engine(key: PathBuf, init_epoch: u64, engine: Arc<ThumbEngine>) -> Result<Arc<ThumbEngine>, MiaoFfiResult> {
    let (db_ctx, folder_ctx) = {
        let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
        if reg.shutdown_roots.contains(&key) || reg.epoch != init_epoch {
            drop(reg);
            engine.set_upgrade_listener(None);
            engine.shutdown();
            return Err(MiaoFfiResult::err(MiaoFfiErrorCode::Cancelled, "缩略图引擎正在关闭或释放，已中止并发初始化"));
        }
        if let Some(slot) = reg.upgrade_cb {
            engine.set_upgrade_listener(Some(build_upgrade_listener(slot)));
        }
        let ctx = (reg.last_db_path.clone(), reg.last_priority_folder_id.clone());
        reg.engines.insert(key, Arc::clone(&engine));
        ctx
    };
    if db_ctx.is_some() || folder_ctx.is_some() {
        engine.set_library_context(db_ctx, folder_ctx);
    }
    Ok(engine)
}

fn get_or_create_engine(cache_root: &Path) -> Result<Arc<ThumbEngine>, MiaoFfiResult> {
    let key = normalize_cache_key(cache_root);
    {
        let reg = registry().read().unwrap_or_else(|p| p.into_inner());
        if reg.shutdown_roots.contains(&key) {
            return Err(MiaoFfiResult::err(MiaoFfiErrorCode::Cancelled, "缩略图引擎已关闭，拒绝重建"));
        }
        if let Some(existing) = reg.engines.get(&key) {
            return Ok(Arc::clone(existing));
        }
    }
    let _init_guard = engine_init_lock().lock().unwrap_or_else(|p| p.into_inner());
    let (default_cfg, init_epoch) = {
        let reg = registry().read().unwrap_or_else(|p| p.into_inner());
        if reg.shutdown_roots.contains(&key) {
            return Err(MiaoFfiResult::err(MiaoFfiErrorCode::Cancelled, "缩略图引擎已关闭，拒绝重建"));
        }
        if let Some(existing) = reg.engines.get(&key) {
            return Ok(Arc::clone(existing));
        }
        (reg.default_config.clone(), reg.epoch)
    };
    let engine = ThumbEngine::new(&key, default_cfg).map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    insert_new_engine(key, init_epoch, engine)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_configure(
    cache_root: *const c_char,
    tier: u8,
    display_tier: u8,
    preferred_bucket: u32,
    disk_quota_mb: u64,
    sync_thumbs_dir: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let root = req_path(cache_root, "cache_root")?;
        let sync_dir = opt_path(sync_thumbs_dir, "sync_thumbs_dir")?;
        let cfg = ThumbEngineConfig {
            tier: ThumbTier::from_u8(tier),
            display_tier: DisplayTier::from_u8(display_tier),
            preferred_bucket,
            max_dpr: 1.5,
            disk_quota_mb: if disk_quota_mb == 0 { DEFAULT_DISK_QUOTA_MB } else { disk_quota_mb },
            sync_thumbs_dir: sync_dir,
        };
        let key = normalize_cache_key(&root);
        let existing = {
            let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
            reg.shutdown_roots.remove(&key);
            reg.default_config = cfg.clone();
            reg.engines.get(&key).cloned()
        };
        if let Some(eng) = existing {
            eng.reconfigure(cfg);
            return Ok(MiaoFfiResult::ok());
        }
        let _init_guard = engine_init_lock().lock().unwrap_or_else(|p| p.into_inner());
        let (recheck, init_epoch) = {
            let reg = registry().read().unwrap_or_else(|p| p.into_inner());
            (reg.engines.get(&key).cloned(), reg.epoch)
        };
        if let Some(eng) = recheck {
            eng.reconfigure(cfg);
            return Ok(MiaoFfiResult::ok());
        }
        let eng = ThumbEngine::new(&key, cfg).map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        insert_new_engine(key, init_epoch, eng)?;
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_set_upgrade_callback(
    callback: MiaoFfiEventCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let slot = callback.map(|_| UpgradeCallbackSlot { cb: callback, user_data: user_data as usize });
        let engines: Vec<Arc<ThumbEngine>> = {
            let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
            reg.upgrade_cb = slot;
            reg.engines.values().cloned().collect()
        };
        for eng in engines {
            eng.set_upgrade_listener(slot.map(build_upgrade_listener));
        }
        Ok(MiaoFfiResult::ok())
    })
}

fn get_existing_engine_by_str(cache_root_str: &str) -> Option<Arc<ThumbEngine>> {
    let reg = registry().read().unwrap_or_else(|p| p.into_inner());
    if reg.engines.is_empty() {
        return None;
    }
    if reg.engines.len() == 1 {
        let (k, eng) = reg.engines.iter().next()?;
        if path_matches_cache_key(cache_root_str, k) {
            return Some(Arc::clone(eng));
        }
    }
    reg.engines.get(&normalize_cache_key(Path::new(cache_root_str))).cloned()
}

fn path_matches_cache_key(raw: &str, normalized_key: &Path) -> bool {
    let Some(key_str) = normalized_key.to_str() else { return false };
    #[cfg(windows)]
    {
        let trimmed = raw.trim_end_matches(['\\', '/']);
        let a = if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' { raw } else { trimmed };
        a.len() == key_str.len()
            && a.bytes().zip(key_str.bytes()).all(|(x, y)| {
                (if x == b'/' { b'\\' } else { x.to_ascii_lowercase() }) == y
            })
    }
    #[cfg(not(windows))]
    {
        let trimmed = if raw.len() > 1 { raw.trim_end_matches('/') } else { raw };
        trimmed == key_str
    }
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_try_mem_hit(req: MiaoFfiThumbRequest) -> MiaoFfiImageResult {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let asset_id = match req_str_borrowed(req.asset_id, "asset_id") {
            Ok(s) => s,
            Err(e) => return MiaoFfiImageResult::from_error(e),
        };
        let cache_root = match req_str_borrowed(req.cache_root, "cache_root") {
            Ok(s) => s,
            Err(e) => return MiaoFfiImageResult::from_error(e),
        };
        let Some(engine) = get_existing_engine_by_str(cache_root) else {
            return MiaoFfiImageResult::empty_miss();
        };
        match engine.try_memory_hit_borrowed(asset_id, req.bucket, ThumbTier::from_u8(req.tier), req.lod_max_edge, req.requested_edge) {
            Some(out) => pack_thumb_output(out, true),
            None => MiaoFfiImageResult::empty_miss(),
        }
    }))
    .unwrap_or_else(|_| {
        MiaoFfiImageResult::from_error(MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, "try_mem_hit 内部发生 panic"))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_submit_async(
    req: MiaoFfiThumbRequest,
    callback: MiaoFfiThumbCallback,
    user_data: *mut c_void,
) -> u64 {
    let Some(cb) = callback else { return 0 };
    let ud = user_data as usize;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (cache_root, thumb_req) = match parse_request(&req) {
            Ok(p) => p,
            Err(e) => { cb(0, MiaoFfiImageResult::from_error(e), ud as *mut c_void); return 0; }
        };
        let engine = match get_or_create_engine(&cache_root) {
            Ok(e) => e,
            Err(e) => { cb(0, MiaoFfiImageResult::from_error(e), ud as *mut c_void); return 0; }
        };
        engine.submit_async_with_id(thumb_req, move |tid, res| {
            let ffi_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match res {
                Ok(out) => pack_thumb_output(out, false),
                Err(err) => MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err)),
            }))
            .unwrap_or_else(|_| {
                MiaoFfiImageResult::from_error(MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, "pack_thumb_output 内部发生 panic"))
            });
            cb(tid, ffi_res, ud as *mut c_void);
        })
    }))
    .unwrap_or_else(|_| {
        cb(0, MiaoFfiImageResult::from_error(MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, "submit_async 内部发生 panic")), ud as *mut c_void);
        0
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_cancel(cache_root: *const c_char, task_id: u64) -> bool {
    if task_id == 0 {
        return false;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        req_str_borrowed(cache_root, "cache_root")
            .ok()
            .and_then(get_existing_engine_by_str)
            .is_some_and(|eng| eng.cancel(task_id))
    }))
    .unwrap_or(false)
}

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

/// 在所有已激活的 `ThumbEngine` 实例中失效指定资产的 L1 缩略图缓存（供后台监听/扫盘变更调用）。
pub(crate) fn invalidate_assets_all_engines(asset_ids: &[String]) {
    if asset_ids.is_empty() {
        return;
    }
    let engines: Vec<Arc<ThumbEngine>> = registry()
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .engines
        .values()
        .cloned()
        .collect();
    for eng in engines {
        for aid in asset_ids {
            eng.invalidate_asset(aid);
            if !aid.starts_with("asset/") {
                eng.invalidate_asset(&format!("asset/{aid}"));
            }
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_stats(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        let root = req_path(cache_root, "cache_root")?;
        let Some(engine) = get_existing_engine(&root) else {
            let cfg = registry()
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .default_config
                .clone();
            return Ok(json_ok(&serde_json::json!({
                "fileCount": 0u64,
                "totalBytes": 0u64,
                "diskQuotaMb": cfg.disk_quota_mb,
                "memoryEntries": 0usize,
                "memoryBytes": 0usize,
                "memoryBudgetBytes": 0usize,
                "workerCount": 0usize,
                "pendingHigh": 0usize,
                "pendingMedium": 0usize,
                "pendingLow": 0usize,
                "nasHydrated": 0u64,
                "nasUploaded": 0u64,
                "prewarmActive": false,
                "prewarmDone": 0u64,
                "prewarmTotal": 0u64,
                "pregenActive": false,
                "pregenPaused": false,
                "pregenQuotaReached": false,
                "pregenDone": 0u64,
                "pregenGenerated": 0u64,
                "pregenTotal": 0u64,
                "tier": cfg.tier.as_str(),
                "displayTier": cfg.display_tier.as_str(),
            })));
        };
        let st = engine.stats();
        Ok(json_ok(&serde_json::json!({
            "fileCount": st.disk.file_count,
            "totalBytes": st.disk.total_bytes,
            "diskQuotaMb": st.disk_quota_mb,
            "memoryEntries": st.memory.entries,
            "memoryBytes": st.memory.used_bytes,
            "memoryBudgetBytes": st.memory.max_bytes,
            "workerCount": st.scheduler.worker_count,
            "pendingHigh": st.scheduler.pending_high,
            "pendingMedium": st.scheduler.pending_medium,
            "pendingLow": st.scheduler.pending_low,
            "nasHydrated": st.shared.nas_hydrated,
            "nasUploaded": st.shared.nas_uploaded,
            "prewarmActive": st.shared.prewarm_active,
            "prewarmDone": st.shared.prewarm_done,
            "prewarmTotal": st.shared.prewarm_total,
            "pregenActive": st.pregen.active,
            "pregenPaused": st.pregen.paused,
            "pregenQuotaReached": st.pregen.quota_reached,
            "pregenDone": st.pregen.done,
            "pregenGenerated": st.pregen.generated,
            "pregenTotal": st.pregen.total,
            "tier": st.tier.as_str(),
            "displayTier": st.display_tier.as_str(),
        })))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_clear_all(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        let engine = get_or_create_engine(&req_path(cache_root, "cache_root")?)?;
        engine.clear_all().map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_start_nas_prewarm(
    cache_root: *const c_char,
    db_path: *const c_char,
    nas_sync_dir: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let engine = get_or_create_engine(&req_path(cache_root, "cache_root")?)?;
        engine.start_nas_prewarm(req_path(db_path, "db_path")?, req_path(nas_sync_dir, "nas_sync_dir")?);
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_cancel_nas_prewarm(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        if let Some(eng) = get_existing_engine(&req_path(cache_root, "cache_root")?) {
            eng.cancel_nas_prewarm();
        }
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_start_bg_pregen(
    cache_root: *const c_char,
    db_path: *const c_char,
    bucket: u32,
) -> MiaoFfiResult {
    ffi_try(|| {
        let engine = get_or_create_engine(&req_path(cache_root, "cache_root")?)?;
        engine.start_bg_pregen(req_path(db_path, "db_path")?, bucket);
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_cancel_bg_pregen(cache_root: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        if let Some(eng) = get_existing_engine(&req_path(cache_root, "cache_root")?) {
            eng.cancel_bg_pregen();
        }
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_set_fast_scrolling(
    cache_root: *const c_char,
    fast_scrolling: bool,
) -> MiaoFfiResult {
    ffi_try(|| {
        if let Some(eng) = get_existing_engine(&req_path(cache_root, "cache_root")?) {
            eng.set_fast_scrolling(fast_scrolling);
        }
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_prewarm_cached_batch(
    cache_root: *const c_char,
    request_json: *const c_char,
) -> MiaoFfiResult {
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
        #[serde(default = "default_one")]
        tier: u8,
        #[serde(default = "default_two")]
        display_tier: u8,
        #[serde(default)]
        requested_edge: u32,
        #[serde(default)]
        priority: u8,
        #[serde(default)]
        replace_group: u8,
        #[serde(default = "default_max_items")]
        max_items: usize,
        #[serde(default)]
        items: Vec<PrewarmItem>,
    }
    fn default_one() -> u8 { 1 }
    fn default_two() -> u8 { 2 }
    fn default_max_items() -> usize { 24 }

    ffi_try(|| {
        let engine = get_or_create_engine(&req_path(cache_root, "cache_root")?)?;
        let parsed: PrewarmBatchRequest = parse_req(&req_cstr(request_json, "request_json")?, "预热请求 JSON")?;
        let pairs = parsed
            .items
            .into_iter()
            .map(|it| (it.asset_id, it.file_hash.map(|h| h.trim().to_string()).filter(|h| !h.is_empty())))
            .collect();
        let submitted = engine.prewarm_cached_window(
            pairs,
            parsed.bucket,
            ThumbTier::from_u8(parsed.tier),
            DisplayTier::from_u8(parsed.display_tier),
            parsed.requested_edge,
            ThumbPriority::from_u8(parsed.priority),
            parsed.replace_group,
            parsed.max_items,
        );
        Ok(json_ok(&serde_json::json!({ "submitted": submitted })))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_trim_memory(
    cache_root: *const c_char,
    target_bytes: usize,
) -> MiaoFfiResult {
    ffi_try(|| {
        miaopic_core::db::pool::shrink_all();
        let Some(eng) = get_existing_engine(&req_path(cache_root, "cache_root")?) else {
            #[cfg(windows)]
            crate::win_alloc::compact_rust_heap();
            return Ok(MiaoFfiResult::ok_json(r#"{"entries":0,"usedBytes":0,"maxBytes":0}"#.to_string()));
        };
        let st = eng.trim_memory(target_bytes);
        #[cfg(windows)]
        crate::win_alloc::compact_rust_heap();
        Ok(json_ok(&serde_json::json!({
            "entries": st.entries,
            "usedBytes": st.used_bytes,
            "maxBytes": st.max_bytes,
        })))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_invalidate_color_pipeline(
    cache_root: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let root = req_path(cache_root, "cache_root")?;
        if let Some(eng) = get_existing_engine(&root) {
            eng.invalidate_color_pipeline()
                .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        } else if root.join("thumb_cache.db").is_file() {
            if let Ok(idx) = miaopic_core::media::ThumbCacheIndex::open(&root) {
                idx.mark_color_pipeline_stale()
                    .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
            }
        }
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_set_library_context(
    cache_root: *const c_char,
    db_path: *const c_char,
    priority_folder_id: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let root = req_path(cache_root, "cache_root")?;
        let db = opt_path(db_path, "db_path")?;
        let folder = opt_cstr(priority_folder_id, "priority_folder_id")?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let existing = {
            let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
            reg.last_db_path = db.clone();
            reg.last_priority_folder_id = folder.clone();
            reg.engines.get(&normalize_cache_key(&root)).cloned()
        };
        if let Some(eng) = existing {
            eng.set_library_context(db, folder);
        }
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_refresh_unenriched(
    cache_root: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let root = req_path(cache_root, "cache_root")?;
        if let Some(eng) = get_existing_engine(&root) {
            eng.refresh_unenriched_hints();
        }
        Ok(MiaoFfiResult::ok())
    })
}

#[no_mangle]
pub extern "C" fn miaopic_thumb_shutdown_all() -> MiaoFfiResult {
    ffi_try(|| {
        miaopic_core::db::pool::evict_all();
        crate::board_ops::prune_board_patch_seq_for_db(None);
        crate::search_ops::evict_smart_folder_cache(None);
        let engines: Vec<Arc<ThumbEngine>> = {
            let mut reg = registry().write().unwrap_or_else(|p| p.into_inner());
            let state = &mut *reg;
            state.epoch = state.epoch.wrapping_add(1);
            state.upgrade_cb = None;
            state.last_db_path = None;
            state.last_priority_folder_id = None;
            let mut drained = Vec::with_capacity(state.engines.len());
            for (k, e) in state.engines.drain() {
                state.shutdown_roots.insert(k);
                drained.push(e);
            }
            drained
        };
        for eng in engines {
            eng.set_upgrade_listener(None);
            eng.shutdown();
        }
        Ok(MiaoFfiResult::ok())
    })
}

fn pack_thumb_output(out: ThumbResolveOutput, fast_mem_hit: bool) -> MiaoFfiImageResult {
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
        cache_path: if fast_mem_hit { std::ptr::null_mut() } else { into_c_string(&px.cache_path.to_string_lossy()) },
        source_hash: if fast_mem_hit { std::ptr::null_mut() } else { into_c_string(&px.source_hash) },
        rgba_ptr,
        rgba_len,
        rgba_cap: 0,
        rgba_arc_ctx,
    }
}

unsafe fn req_str_borrowed<'a>(ptr: *const c_char, name: &str) -> Result<&'a str, MiaoFfiResult> {
    if ptr.is_null() {
        return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不能为空")));
    }
    let s = std::ffi::CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不是合法 UTF-8"))
    })?;
    if s.trim().is_empty() {
        return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不能为空字符串")));
    }
    Ok(s)
}

unsafe fn parse_request(req: &MiaoFfiThumbRequest) -> Result<(PathBuf, ThumbRequest), MiaoFfiResult> {
    Ok((
        req_path(req.cache_root, "cache_root")?,
        ThumbRequest {
            asset_id: req_cstr(req.asset_id, "asset_id")?,
            source_path: req_path(req.source_path, "source_path")?,
            known_file_hash: opt_cstr(req.known_file_hash, "known_file_hash")?.map(|s| s.trim().to_string()),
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
