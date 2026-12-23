//! 素材库整库文件夹导出、`.miaopack` 导出（全库 / 文件夹含子文件夹）与 `.miaopack` 导入 C ABI 异步入口。

use std::ffi::{c_char, c_void};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use miaopic_core::db::folder_export;
use miaopic_core::pack::{export_pack_pooled, import_pack_pooled, PackExportScope};

use crate::clipboard_import::guard_writable_for;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{
    core_result_json, ffi_try, json_ok, opt_cstr, req_path, SendPtr,
};
use crate::import_ops::{FfiProgressSink, TaskGuard};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

/// 将整个素材库按文件夹树层级导出到 `target_dir/<库名>` 下。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_library_export_folder_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    library_name: *const c_char,
    target_dir: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let name = opt_cstr(library_name, "library_name")?.unwrap_or_default();
        let tdir = req_path(target_dir, "target_dir")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            core_result_json(folder_export::export_library_folder_tree_pooled(&db, &name, &tdir))
        }))
    })
}

/// 导出 `.miaopack` 素材包：`folder_id` 为空/NULL 时导出整个素材库；非空时导出该文件夹及全部子文件夹。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_pack_export_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    pack_name: *const c_char,
    target_pack_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let fid = opt_cstr(folder_id, "folder_id")?;
        let pname = opt_cstr(pack_name, "pack_name")?;
        let out_path = req_path(target_pack_path, "target_pack_path")?;
        let scope = match fid {
            Some(id) => PackExportScope::Folder(id),
            None => PackExportScope::Library,
        };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            core_result_json(export_pack_pooled(&db, &scope, pname.as_deref(), &out_path))
        }))
    })
}

/// 异步导入 `.miaopack` 素材包（支持 100ms 节流进度与取消）：
/// `parent_folder_id` 为空/NULL 时在根目录创建素材包同名文件夹，非空时作为子文件夹创建。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_pack_import_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    pack_path: *const c_char,
    parent_folder_id: *const c_char,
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
        let db = match req_path(db_path, "db_path") {
            Ok(v) => v,
            Err(e) => return e,
        };
        if let Some(ro_err) = guard_writable_for(&db) {
            return ro_err;
        }
        let pack = match req_path(pack_path, "pack_path") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let parent_id = match opt_cstr(parent_folder_id, "parent_folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };

        let registry = engine.import_tasks();
        let (task_id, cancel_token) = registry.register();
        let task_id_ret = task_id.clone();
        let shutting_down = engine.shutting_down_flag();
        let ev_ud = SendPtr::new(event_user_data);
        let done_ud = SendPtr::new(done_user_data);

        let spawn_res = engine.spawn_blocking_task(move || {
            let _guard = TaskGuard::new(registry, task_id.clone());
            let sink = FfiProgressSink::new(event_cb, ev_ud, Arc::clone(&shutting_down));
            let res = ffi_catch_unwind(|| {
                core_result_json(import_pack_pooled(
                    &db,
                    &pack,
                    parent_id.as_deref(),
                    Some(cancel_token),
                    &sink,
                    &task_id,
                ))
            });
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
