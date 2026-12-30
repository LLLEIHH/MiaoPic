//! 索引素材库多文件夹归类询问、副本复制、删除迁移预检、增量重扫与忽略名单 FFI 接口。

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use miaopic_core::db::{indexed_fs, pool};
use miaopic_core::import::types::{ImportProgress, ImportStatus, ProgressSink};
use miaopic_core::sync::disk_scan::{self, DiskScanMode, DiskScanOptions};
use serde::Deserialize;

use crate::clipboard_import::guard_writable_for;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{
    core_result_json, dispatch_db, dispatch_db_str, json_ok, parse_req, ro_json_op, rw_json_op,
};
use crate::import_ops::{FfiProgressSink, SendPtr, TaskGuard};
use crate::library::req_cstr;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssignPlanReq {
    asset_ids: Vec<String>,
    folder_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeletePlanReq {
    asset_ids: Vec<String>,
    #[serde(default)]
    context_folder_id: Option<String>,
    #[serde(default)]
    context_folder_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelocateDetachReq {
    asset_ids: Vec<String>,
    target_folder_id: String,
    #[serde(default)]
    detach_folder_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckImportDupsReq {
    paths: Vec<String>,
    #[serde(default)]
    target_folder_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestoreIgnoredReq {
    #[serde(default)]
    rel_keys: Vec<String>,
}

fn indexed_assign_plan_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: AssignPlanReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    ro_json_op(db_path, |db| indexed_fs::plan_indexed_assign(db.conn(), db_path, &req.asset_ids, &req.folder_ids))
}

fn indexed_copy_to_folders_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: AssignPlanReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Some(ro) = guard_writable_for(db_path) {
        return ro;
    }
    core_result_json(
        indexed_fs::copy_assets_to_folders_pooled(db_path, &req.asset_ids, &req.folder_ids)
            .map(|created| serde_json::json!({ "created": created })),
    )
}

fn indexed_delete_plan_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: DeletePlanReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut ctx_ids = req.context_folder_ids;
    if ctx_ids.is_empty() {
        if let Some(single) = req.context_folder_id.filter(|s| !s.trim().is_empty()) {
            ctx_ids.push(single);
        }
    }
    ro_json_op(db_path, |db| {
        indexed_fs::plan_indexed_delete_multi(db.conn(), db_path, &req.asset_ids, &ctx_ids)
    })
}

fn indexed_relocate_and_detach_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: RelocateDetachReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Some(ro) = guard_writable_for(db_path) {
        return ro;
    }
    core_result_json(
        indexed_fs::relocate_and_detach_assets_pooled(
            db_path,
            &req.asset_ids,
            &req.target_folder_id,
            req.detach_folder_id.as_deref(),
        )
        .map(|moved| serde_json::json!({ "moved": moved })),
    )
}

fn import_check_indexed_dups_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: CheckImportDupsReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    core_result_json(indexed_fs::check_indexed_import_dups_pooled(
        db_path,
        &req.paths,
        req.target_folder_id.as_deref(),
    ))
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_assign_plan_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, indexed_assign_plan_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_copy_to_folders_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, indexed_copy_to_folders_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_delete_plan_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, indexed_delete_plan_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_relocate_and_detach_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, indexed_relocate_and_detach_sync)
}

fn indexed_ignored_list_sync(db_path: &Path) -> MiaoFfiResult {
    ro_json_op(db_path, |db| {
        let items = indexed_fs::list_ignored_paths(db.conn(), db_path)?;
        Ok(serde_json::json!({ "items": items }))
    })
}

fn indexed_ignored_restore_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: RestoreIgnoredReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    rw_json_op(db_path, |db| {
        let restored = indexed_fs::restore_ignored_paths(db.conn(), db_path, &req.rel_keys)?;
        Ok(serde_json::json!({ "restored": restored }))
    })
}

fn run_indexed_rescan_job(
    db_path: &Path,
    task_id: &str,
    cancel_token: Arc<std::sync::atomic::AtomicBool>,
    sink: &dyn ProgressSink,
) -> MiaoFfiResult {
    let resolved = pool::with_ro(db_path, |db| {
        let conn = db.conn();
        if let Some((root, nas_lib_id)) = indexed_fs::nas_shared_root(conn)? {
            return Ok(Some((root, DiskScanMode::NasShared { nas_library_id: nas_lib_id })));
        }
        Ok(indexed_fs::primary_indexed_root(conn, db_path)?
            .map(|root| (root, DiskScanMode::LocalIndexed)))
    });
    let (root, mode) = match resolved {
        Ok(Some(v)) => v,
        Ok(None) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "当前素材库不是索引素材库或 NAS 共享库，无法执行磁盘扫描",
            );
        }
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };

    sink.emit(&ImportProgress {
        task_id: task_id.to_string(),
        total: 0,
        done: 0,
        created: 0,
        failed: 0,
        duplicates: 0,
        folders_ready: false,
        current_file: "正在扫描磁盘目录结构...".into(),
        status: ImportStatus::Running,
        errors: Vec::new(),
    });

    let tid_owned = task_id.to_string();
    let progress_cb = |p: &disk_scan::DiskScanProgress| {
        sink.emit(&ImportProgress {
            task_id: tid_owned.clone(),
            total: p.total,
            done: p.done,
            created: p.created,
            failed: 0,
            duplicates: 0,
            folders_ready: p.folders_ready,
            current_file: p.current_file.clone(),
            status: ImportStatus::Running,
            errors: Vec::new(),
        });
    };
    let ingest_mode = match mode {
        DiskScanMode::LocalIndexed => disk_scan::DiskScanIngestMode::FastHeaderOnly,
        DiskScanMode::NasShared { .. } => disk_scan::DiskScanIngestMode::FastSkeletonOnly,
    };
    let mut opts = DiskScanOptions {
        mode,
        ingest_mode,
        cancel: Some(cancel_token),
        progress: Some(&progress_cb),
        dir_mtime_cache: None,
        force_full_stat: false,
    };

    match disk_scan::scan_disk_pooled(db_path, &root.id, Path::new(&root.root_path), &mut opts) {
        Ok(stats) => {
            if !stats.updated_asset_ids.is_empty() {
                crate::thumb::invalidate_assets_all_engines(&stats.updated_asset_ids);
            }
            let status = if stats.cancelled {
                ImportStatus::Cancelled
            } else {
                ImportStatus::Completed
            };
            sink.emit(&ImportProgress {
                task_id: task_id.to_string(),
                total: 0,
                done: 0,
                created: stats.assets_added as usize,
                failed: 0,
                duplicates: 0,
                folders_ready: true,
                current_file: String::new(),
                status,
                errors: Vec::new(),
            });
            json_ok(&stats)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

/// 异步全量/增量扫描索引库或 NAS 共享库磁盘目录（支持 100ms 进度流与 `miaopic_import_cancel` 取消）。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_indexed_rescan_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
    done_cb: MiaoFfiAsyncCallback,
    done_user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let engine = match MiaoEngineHandle::lookup(handle) {
            Ok(e) => e,
            Err(err) => return err,
        };
        let Some(done) = done_cb else {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "done_cb 不能为空");
        };
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        if let Some(ro_err) = guard_writable_for(&db) {
            return ro_err;
        }

        let registry = engine.import_tasks();
        let (task_id, cancel_token) = registry.register();
        let task_id_ret = task_id.clone();
        let shutting_down = engine.shutting_down_flag();
        let ev_ud = SendPtr::new(event_user_data);
        let done_ud = SendPtr::new(done_user_data);

        let spawn_res = engine.spawn_blocking_task(move || {
            let _guard = TaskGuard::new(registry, task_id.clone());
            let sink = FfiProgressSink::new(event_cb, ev_ud, Arc::clone(&shutting_down));
            let res = ffi_catch_unwind(|| run_indexed_rescan_job(&db, &task_id, cancel_token, &sink));
            if !shutting_down.load(Ordering::SeqCst) {
                done(request_id, res, done_ud.as_ptr());
            } else {
                crate::error::free_ffi_result(res);
            }
        });

        match spawn_res {
            Ok(()) => json_ok(&serde_json::json!({ "taskId": task_id_ret })),
            Err(e) => {
                engine.import_tasks().finish(&task_id_ret);
                e
            }
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_ignored_list_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db(handle, request_id, db_path, callback, user_data, indexed_ignored_list_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_ignored_restore_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(
        handle,
        request_id,
        db_path,
        request_json,
        "request_json",
        callback,
        user_data,
        indexed_ignored_restore_sync,
    )
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_import_check_indexed_dups_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, import_check_indexed_dups_sync)
}
