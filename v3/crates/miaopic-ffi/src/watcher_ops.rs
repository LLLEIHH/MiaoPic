//! 多槽目录监听与合批增量同步 FFI 桥接（Step 1.2）。
//!
//! 升级 v1 单槽监听为 `HashMap<root_id, Watcher>` 多槽管理：
//! - 支持同时监听多个在线 `indexed` 根目录；
//! - 文件变化合批后自动在后台线程执行 `watcher::apply_changes`（删除仅标 `is_offline = 1` 绝不删元数据）；
//! - 经 `MiaoFfiEventCallback` 向 C++ 推送 `watch:changed` 事件触发 UI 增量刷新；
//! - 关闭库 / 销毁引擎时保证全部监听器 `stop()` + `join()`。

use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use miaopic_core::db::conn::{Db, OpenMode};
use miaopic_core::db::roots::{self, RootMode};
use miaopic_core::db::sync_safety;
use miaopic_core::watcher::{apply_changes, ChangeCallback, WatchEvent, Watcher, WatcherConfig};
use serde::Serialize;

use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::{json_ok, req_cstr};
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

struct SendPtr(*mut c_void);
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

impl SendPtr {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WatchSlotDto {
    root_id: String,
    watch_dir: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WatchChangedEventDto {
    root_id: String,
    added: usize,
    removed: usize,
    created: usize,
    restored: usize,
    marked_offline: usize,
    applied: bool,
    sample: Vec<String>,
}

/// 为指定 `root_id` 启动目录监听（若同槽已有监听器先安全停旧启新）。
pub(crate) unsafe fn watcher_start_impl(
    handle: *const MiaoEngineHandle,
    db_path: *const c_char,
    root_id: *const c_char,
    root_path: *const c_char,
    debounce_ms: u32,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
        }
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        let rid = match req_cstr(root_id, "root_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let rpath = match req_cstr(root_path, "root_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };

        let engine = &*handle;
        match start_one_watcher(engine, &db, &rid, &rpath, debounce_ms, event_cb, event_user_data) {
            Ok(slot) => json_ok(&slot),
            Err(err) => err,
        }
    })
}

/// 自动为库内全部在线 `indexed` 根目录启动多槽目录监听。
pub(crate) unsafe fn watcher_start_all_indexed_impl(
    handle: *const MiaoEngineHandle,
    db_path: *const c_char,
    debounce_ms: u32,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
        }
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        if !db.exists() {
            return json_ok(&serde_json::json!({ "started": [], "skippedOffline": [] }));
        }

        let conn_db = match Db::open(&db, OpenMode::ReadOnly) {
            Ok(d) => d,
            Err(err) => return MiaoFfiResult::from_core_error(&err),
        };
        let root_list = roots::list(conn_db.conn());
        let _ = conn_db.close();
        let all_roots = match root_list {
            Ok(v) => v,
            Err(err) => return MiaoFfiResult::from_core_error(&err),
        };

        let engine = &*handle;
        let mut started: Vec<WatchSlotDto> = Vec::new();
        let mut skipped_offline: Vec<String> = Vec::new();

        for r in all_roots {
            if r.mode != RootMode::Indexed {
                continue;
            }
            if r.is_offline || !roots::path_reachable(&r.root_path) {
                skipped_offline.push(r.id);
                continue;
            }
            let rpath = PathBuf::from(&r.root_path);
            if let Ok(slot) = start_one_watcher(
                engine,
                &db,
                &r.id,
                &rpath,
                debounce_ms,
                event_cb,
                event_user_data,
            ) {
                started.push(slot);
            }
        }

        json_ok(&serde_json::json!({
            "started": started,
            "skippedOffline": skipped_offline,
        }))
    })
}

/// 停止指定 `root_id` 的目录监听（幂等）。
pub(crate) unsafe fn watcher_stop_impl(
    handle: *const MiaoEngineHandle,
    root_id: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
        }
        let rid = match req_cstr(root_id, "root_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let engine = &*handle;
        let watchers = engine.watchers();
        let old = match watchers.lock() {
            Ok(mut map) => map.remove(&rid),
            Err(poisoned) => poisoned.into_inner().remove(&rid),
        };
        let stopped = if let Some(w) = old {
            w.stop();
            true
        } else {
            false
        };
        json_ok(&serde_json::json!({ "rootId": rid, "stopped": stopped }))
    })
}

/// 停止全部活跃目录监听器并等待线程退出。
pub(crate) unsafe fn watcher_stop_all_impl(handle: *const MiaoEngineHandle) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
        }
        let stopped_count = (&*handle).stop_all_watchers();
        json_ok(&serde_json::json!({ "stoppedCount": stopped_count }))
    })
}

/// 查询当前全部活跃监听器槽位状态。
pub(crate) unsafe fn watcher_status_impl(handle: *const MiaoEngineHandle) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
        }
        let watchers = (&*handle).watchers();
        let slots: Vec<WatchSlotDto> = match watchers.lock() {
            Ok(map) => map
                .values()
                .map(|w| WatchSlotDto {
                    root_id: w.root_id().to_string(),
                    watch_dir: w.watch_dir().to_string_lossy().to_string(),
                })
                .collect(),
            Err(poisoned) => poisoned
                .into_inner()
                .values()
                .map(|w| WatchSlotDto {
                    root_id: w.root_id().to_string(),
                    watch_dir: w.watch_dir().to_string_lossy().to_string(),
                })
                .collect(),
        };
        json_ok(&serde_json::json!({ "slots": slots }))
    })
}

fn start_one_watcher(
    engine: &MiaoEngineHandle,
    db_path: &Path,
    root_id: &str,
    root_path: &Path,
    debounce_ms: u32,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) -> Result<WatchSlotDto, MiaoFfiResult> {
    let mut cfg = WatcherConfig::new(root_id, root_path);
    if debounce_ms > 0 {
        cfg.debounce = Duration::from_millis(u64::from(debounce_ms));
    }

    let db_owned = db_path.to_path_buf();
    let root_id_owned = root_id.to_string();
    let root_path_owned = root_path.to_path_buf();
    let shutting_down = engine.shutting_down_flag();
    let ud = SendPtr(event_user_data);

    let on_change: ChangeCallback = Arc::new(move |ev: &WatchEvent| {
        if shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let mut created = 0usize;
        let mut restored = 0usize;
        let mut marked_offline = 0usize;
        let mut applied = false;

        if !sync_safety::is_current_read_only() && db_owned.exists() {
            if let Ok(mut db) = Db::open(&db_owned, OpenMode::ReadWrite) {
                if let Ok(out) = apply_changes(
                    db.conn_mut(),
                    &root_id_owned,
                    &root_path_owned,
                    &ev.changes,
                ) {
                    created = out.created;
                    restored = out.restored;
                    marked_offline = out.marked_offline;
                    applied = out.changed();
                }
                let _ = db.close();
            }
        }

        if let Some(cb) = event_cb {
            let dto = WatchChangedEventDto {
                root_id: ev.root_id.clone(),
                added: ev.added,
                removed: ev.removed,
                created,
                restored,
                marked_offline,
                applied,
                sample: ev.sample.clone(),
            };
            if let Ok(json) = serde_json::to_string(&dto) {
                if let (Ok(ev_c), Ok(json_c)) = (CString::new("watch:changed"), CString::new(json))
                {
                    cb(ev_c.as_ptr(), json_c.as_ptr(), ud.as_ptr());
                }
            }
        }
    });

    let watcher = Watcher::start(cfg, on_change).map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    let slot = WatchSlotDto {
        root_id: watcher.root_id().to_string(),
        watch_dir: watcher.watch_dir().to_string_lossy().to_string(),
    };

    let watchers = engine.watchers();
    let old = match watchers.lock() {
        Ok(mut map) => map.insert(root_id.to_string(), watcher),
        Err(poisoned) => poisoned.into_inner().insert(root_id.to_string(), watcher),
    };
    if let Some(prev) = old {
        prev.stop();
    }
    Ok(slot)
}
