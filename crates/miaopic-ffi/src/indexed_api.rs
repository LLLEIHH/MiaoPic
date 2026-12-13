//! 索引素材库多文件夹归类询问、副本复制、删除迁移预检与执行 FFI 接口。

use std::ffi::{c_char, c_void};
use std::path::Path;

use miaopic_core::db::indexed_fs;
use serde::Deserialize;

use crate::clipboard_import::guard_writable_for;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{core_result_json, dispatch_db_str, parse_req, ro_json_op};
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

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
    ro_json_op(db_path, |db| {
        indexed_fs::plan_indexed_delete(db.conn(), db_path, &req.asset_ids, req.context_folder_id.as_deref())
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

#[no_mangle]
pub unsafe extern "C" fn miaopic_import_check_indexed_dups_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, import_check_indexed_dups_sync)
}
