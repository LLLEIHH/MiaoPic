//! 多槽目录监听与合批增量同步 FFI 桥接（Step 1.2）。

use std::ffi::{c_char, c_void, CString};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use miaopic_core::db::roots::{self, RootMode};
use miaopic_core::db::{pool, sync_safety};
use miaopic_core::watcher::{
    apply_changes_pooled, ChangeCallback, WatchEvent, Watcher, WatcherConfig,
};
use serde::Serialize;

use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, json_ok, req_path, SendPtr};
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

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

/// 自动为库内全部在线 `indexed` 根目录启动多槽目录监听。
pub(crate) unsafe fn watcher_start_all_indexed_impl(
    handle: *const MiaoEngineHandle,
    db_path: *const c_char,
    debounce_ms: u32,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let engine = MiaoEngineHandle::lookup(handle)?;
        let db = req_path(db_path, "db_path")?;
        if !db.exists() {
            return Ok(json_ok(&serde_json::json!({ "started": [], "skippedOffline": [] })));
        }
        let all_roots = pool::with_ro(&db, |d| roots::list(d.conn()))
            .map_err(|err| MiaoFfiResult::from_core_error(&err))?;
        let mut started = Vec::new();
        let mut skipped_offline = Vec::new();
        for r in all_roots.into_iter().filter(|r| r.mode == RootMode::Indexed) {
            if r.is_offline || !roots::path_reachable(&r.root_path) {
                skipped_offline.push(r.id);
                continue;
            }
            if let Ok(slot) = start_one_watcher(&engine, &db, &r.id, Path::new(&r.root_path), debounce_ms, event_cb, event_user_data) {
                started.push(slot);
            }
        }
        Ok(json_ok(&serde_json::json!({ "started": started, "skippedOffline": skipped_offline })))
    })
}

/// 停止全部活跃目录监听器并等待线程退出。
pub(crate) unsafe fn watcher_stop_all_impl(handle: *const MiaoEngineHandle) -> MiaoFfiResult {
    ffi_try(|| {
        let engine = MiaoEngineHandle::lookup(handle)?;
        Ok(json_ok(&serde_json::json!({ "stoppedCount": engine.stop_all_watchers() })))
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
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if shutting_down.load(Ordering::SeqCst) {
                return;
            }
            let (mut created, mut restored, mut marked_offline, mut applied) = (0, 0, 0, false);
            if !sync_safety::is_read_only_for(&db_owned) && db_owned.exists() {
                if let Ok(out) = apply_changes_pooled(&db_owned, &root_id_owned, &root_path_owned, &ev.changes) {
                    (created, restored, marked_offline, applied) =
                        (out.created, out.restored, out.marked_offline, out.changed());
                }
            }
            if shutting_down.load(Ordering::SeqCst) {
                return;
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
                    if let (Ok(ev_c), Ok(json_c)) = (CString::new("watch:changed"), CString::new(json)) {
                        cb(ev_c.as_ptr(), json_c.as_ptr(), ud.as_ptr());
                    }
                }
            }
        }));
    });

    let watcher = Watcher::start(cfg, on_change).map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    let slot = WatchSlotDto {
        root_id: watcher.root_id().to_string(),
        watch_dir: watcher.watch_dir().to_string_lossy().to_string(),
    };
    let watchers = engine.watchers();
    let old = {
        let mut guard = watchers.lock().unwrap_or_else(|p| p.into_inner());
        if engine.shutting_down_flag().load(Ordering::SeqCst) {
            drop(guard);
            watcher.stop();
            return Err(MiaoFfiResult::err(
                crate::MiaoFfiErrorCode::Cancelled,
                "引擎正在关闭，已中止启动目录监听",
            ));
        }
        guard.insert(root_id.to_string(), watcher)
    };
    if let Some(prev) = old {
        prev.stop();
    }
    Ok(slot)
}
