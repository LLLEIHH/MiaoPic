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

use crate::error::{ffi_catch_unwind, free_ffi_result, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{ffi_try, json_ok, req_path, SendPtr};
use crate::ping::MiaoFfiAsyncCallback;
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
    updated: usize,
    restored: usize,
    marked_offline: usize,
    applied: bool,
    updated_asset_ids: Vec<String>,
    sample: Vec<String>,
}

fn watcher_start_all_indexed_with_engine(
    engine: &MiaoEngineHandle,
    db: &Path,
    debounce_ms: u32,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) -> MiaoFfiResult {
    if engine.is_shutting_down() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::Cancelled, "引擎正在关闭，已中止启动目录监听");
    }
    if !db.exists() {
        return json_ok(&serde_json::json!({ "started": [], "skippedOffline": [] }));
    }
    let (all_roots, nas_root_id) = match pool::with_ro(db, |d| {
        let nas_id = miaopic_core::db::indexed_fs::nas_shared_root(d.conn())?.map(|(r, _)| r.id);
        Ok((roots::list(d.conn())?, nas_id))
    }) {
        Ok(v) => v,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let mut started = Vec::new();
    let mut skipped_offline = Vec::new();
    let mut skipped_nas = Vec::new();
    for r in all_roots.into_iter().filter(|r| r.mode == RootMode::Indexed) {
        if engine.is_shutting_down() {
            let _ = engine.stop_all_watchers();
            return MiaoFfiResult::err(MiaoFfiErrorCode::Cancelled, "引擎正在关闭，已中止启动目录监听");
        }
        // NAS 共享根统一由增量扫盘 + OpLog 协同驱动，严禁启动本地 notify 监听器写入随机 ULID
        if nas_root_id.as_deref() == Some(r.id.as_str()) {
            skipped_nas.push(r.id);
            continue;
        }
        if r.is_offline || !roots::path_reachable(&r.root_path) {
            skipped_offline.push(r.id);
            continue;
        }
        if engine.is_shutting_down() {
            let _ = engine.stop_all_watchers();
            return MiaoFfiResult::err(MiaoFfiErrorCode::Cancelled, "引擎正在关闭，已中止启动目录监听");
        }
        if let Ok(slot) = start_one_watcher(
            engine,
            db,
            &r.id,
            Path::new(&r.root_path),
            debounce_ms,
            event_cb,
            event_user_data,
        ) {
            started.push(slot);
        }
    }
    if engine.is_shutting_down() {
        let _ = engine.stop_all_watchers();
        return MiaoFfiResult::err(MiaoFfiErrorCode::Cancelled, "引擎正在关闭，已中止启动目录监听");
    }
    json_ok(&serde_json::json!({
        "started": started,
        "skippedOffline": skipped_offline,
        "skippedNas": skipped_nas,
    }))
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
        Ok(watcher_start_all_indexed_with_engine(
            &engine,
            &db,
            debounce_ms,
            event_cb,
            event_user_data,
        ))
    })
}

/// 异步在引擎 Tokio 阻塞池中为全部在线 `indexed` 根目录启动多槽目录监听（引擎拥有生命周期，彻底消除退出竞态 UAF）。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_watcher_start_all_indexed_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    debounce_ms: u32,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let engine = MiaoEngineHandle::lookup(handle)?;
        let db = req_path(db_path, "db_path")?;
        let Some(cb) = callback else {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "callback 不能为空",
            ));
        };
        let shutting_down = engine.shutting_down_flag();
        let ev_ud = SendPtr(event_user_data);
        let cb_ud = SendPtr(user_data);
        let eng_for_task = Arc::clone(&engine);

        engine.spawn_blocking_task(move || {
            if shutting_down.load(Ordering::SeqCst) {
                return;
            }
            let res = ffi_catch_unwind(|| {
                watcher_start_all_indexed_with_engine(
                    &eng_for_task,
                    &db,
                    debounce_ms,
                    event_cb,
                    ev_ud.as_ptr(),
                )
            });
            if shutting_down.load(Ordering::SeqCst) {
                let _ = eng_for_task.stop_all_watchers();
                free_ffi_result(res);
            } else {
                cb(request_id, res, cb_ud.as_ptr());
            }
        })?;
        Ok(MiaoFfiResult::ok())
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
            let (mut created, mut updated, mut restored, mut marked_offline, mut applied) =
                (0, 0, 0, 0, false);
            let mut updated_asset_ids = Vec::new();
            if !sync_safety::is_read_only_for(&db_owned) && db_owned.exists() {
                if let Ok(out) = apply_changes_pooled(&db_owned, &root_id_owned, &root_path_owned, &ev.changes) {
                    if !out.updated_asset_ids.is_empty() {
                        crate::thumb::invalidate_assets_all_engines(&out.updated_asset_ids);
                    }
                    applied = out.changed();
                    created = out.created;
                    updated = out.updated;
                    restored = out.restored;
                    marked_offline = out.marked_offline;
                    updated_asset_ids = out.updated_asset_ids;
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
                    updated,
                    restored,
                    marked_offline,
                    applied,
                    updated_asset_ids,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{miaopic_engine_create, miaopic_engine_destroy, miaopic_ffi_result_free};
    use miaopic_core::db::{LibrarySession, OpenOptions};
    use miaopic_core::sync::nas_manifest::init_nas_shared_library;
    use std::ffi::CStr;
    use tempfile::TempDir;

    #[test]
    fn watcher_start_all_indexed_skips_nas_shared_root() {
        let nas_dir = TempDir::new().unwrap();
        let local_dir = TempDir::new().unwrap();
        let session = LibrarySession::open(OpenOptions::new(local_dir.path())).unwrap();
        let db_path = session.db_path().to_path_buf();
        let init = init_nas_shared_library(&db_path, nas_dir.path(), Some("NAS隔离")).unwrap();
        session.close().unwrap();

        unsafe {
            let mut handle: *mut MiaoEngineHandle = std::ptr::null_mut();
            let init_res = miaopic_engine_create(&mut handle);
            assert_eq!(init_res.code, MiaoFfiErrorCode::Ok);
            miaopic_ffi_result_free(init_res);

            let db_c = CString::new(db_path.to_string_lossy().as_ref()).unwrap();
            let res = watcher_start_all_indexed_impl(handle, db_c.as_ptr(), 200, None, std::ptr::null_mut());
            assert_eq!(res.code, MiaoFfiErrorCode::Ok);
            let json: serde_json::Value = serde_json::from_str(
                CStr::from_ptr(res.payload_json).to_str().unwrap(),
            )
            .unwrap();
            miaopic_ffi_result_free(res);

            assert!(json["started"].as_array().unwrap().is_empty(), "NAS 共享根绝不得启动本地 notify 监听");
            let skipped_nas = json["skippedNas"].as_array().unwrap();
            assert_eq!(skipped_nas.len(), 1);
            assert_eq!(skipped_nas[0].as_str().unwrap(), init.root_id);

            let _ = watcher_stop_all_impl(handle);
            miaopic_engine_destroy(handle);
        }
    }

    #[test]
    fn watcher_start_all_indexed_async_reports_result_and_validates_args() {
        use std::sync::mpsc;

        struct CbSlot {
            tx: mpsc::Sender<(u64, MiaoFfiErrorCode, String)>,
        }

        extern "C" fn on_done(req_id: u64, res: MiaoFfiResult, ud: *mut c_void) {
            unsafe {
                let code = res.code;
                let payload = if res.payload_json.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(res.payload_json).to_string_lossy().into_owned()
                };
                miaopic_ffi_result_free(res);
                let slot = &*(ud as *const CbSlot);
                let _ = slot.tx.send((req_id, code, payload));
            }
        }

        let nas_dir = TempDir::new().unwrap();
        let indexed_dir = TempDir::new().unwrap();
        let local_dir = TempDir::new().unwrap();
        let session = LibrarySession::open(OpenOptions::new(local_dir.path())).unwrap();
        let db_path = session.db_path().to_path_buf();
        let init = init_nas_shared_library(&db_path, nas_dir.path(), Some("NAS隔离")).unwrap();
        roots::create(
            session.db().conn(),
            roots::NewLibraryRoot {
                name: "本地索引",
                root_path: &indexed_dir.path().to_string_lossy(),
                volume_id: None,
                mode: RootMode::Indexed,
            },
        )
        .unwrap();
        session.close().unwrap();

        unsafe {
            let db_c = CString::new(db_path.to_string_lossy().as_ref()).unwrap();

            // 1. 空句柄同步拒绝
            let bad_handle = miaopic_watcher_start_all_indexed_async(
                std::ptr::null(),
                1,
                db_c.as_ptr(),
                150,
                None,
                std::ptr::null_mut(),
                Some(on_done),
                std::ptr::null_mut(),
            );
            assert_eq!(bad_handle.code, MiaoFfiErrorCode::InvalidArgs);
            miaopic_ffi_result_free(bad_handle);

            let mut handle: *mut MiaoEngineHandle = std::ptr::null_mut();
            let init_res = miaopic_engine_create(&mut handle);
            assert_eq!(init_res.code, MiaoFfiErrorCode::Ok);
            miaopic_ffi_result_free(init_res);

            // 2. 缺失回调同步拒绝
            let bad_cb = miaopic_watcher_start_all_indexed_async(
                handle,
                2,
                db_c.as_ptr(),
                150,
                None,
                std::ptr::null_mut(),
                None,
                std::ptr::null_mut(),
            );
            assert_eq!(bad_cb.code, MiaoFfiErrorCode::InvalidArgs);
            miaopic_ffi_result_free(bad_cb);

            // 3. 正常异步启动：本地 indexed 启动、NAS 共享根跳过
            let (tx, rx) = mpsc::channel();
            let slot = Box::new(CbSlot { tx });
            let ud = (&*slot as *const CbSlot) as *mut c_void;
            let submit = miaopic_watcher_start_all_indexed_async(
                handle,
                42,
                db_c.as_ptr(),
                150,
                None,
                std::ptr::null_mut(),
                Some(on_done),
                ud,
            );
            assert_eq!(submit.code, MiaoFfiErrorCode::Ok);
            miaopic_ffi_result_free(submit);

            let (req_id, code, payload) = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("async watcher start 回调超时");
            assert_eq!(req_id, 42);
            assert_eq!(code, MiaoFfiErrorCode::Ok);
            let json: serde_json::Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(json["started"].as_array().unwrap().len(), 1);
            let skipped_nas = json["skippedNas"].as_array().unwrap();
            assert_eq!(skipped_nas.len(), 1);
            assert_eq!(skipped_nas[0].as_str().unwrap(), init.root_id);

            let stop_res = watcher_stop_all_impl(handle);
            miaopic_ffi_result_free(stop_res);
            let destroy_res = miaopic_engine_destroy(handle);
            miaopic_ffi_result_free(destroy_res);
            drop(slot);

            // 4. 引擎销毁后使用旧句柄同步拒绝（零 UAF）
            let after_destroy = miaopic_watcher_start_all_indexed_async(
                handle,
                43,
                db_c.as_ptr(),
                150,
                None,
                std::ptr::null_mut(),
                Some(on_done),
                std::ptr::null_mut(),
            );
            assert_eq!(after_destroy.code, MiaoFfiErrorCode::InvalidArgs);
            miaopic_ffi_result_free(after_destroy);
        }
    }
}
