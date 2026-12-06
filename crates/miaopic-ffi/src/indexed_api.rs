//! 索引素材库多文件夹归类询问、副本复制、删除迁移预检与执行 FFI 接口。

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};

use miaopic_core::db::indexed_fs;
use miaopic_core::db::pool;
use serde::{Deserialize, Serialize};

use crate::clipboard_import::guard_writable;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::{json_ok, req_cstr};
use crate::library_api::dispatch_blocking_async;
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CandidateFolderDto {
    id: String,
    name: String,
}

fn indexed_assign_plan_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: AssignPlanReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("request_json 解析失败: {e}"),
            );
        }
    };
    match pool::with_ro(db_path, |db| {
        indexed_fs::plan_indexed_assign(db.conn(), db_path, &req.asset_ids, &req.folder_ids)
    }) {
        Ok(p) => json_ok(&serde_json::json!({
            "isIndexedLibrary": p.is_indexed_library,
            "needsConfirm": p.needs_confirm,
            "conflictCount": p.conflict_count,
            "sampleFileName": p.sample_file_name,
            "targetFolderNames": p.target_folder_names,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

fn indexed_copy_to_folders_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: AssignPlanReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("request_json 解析失败: {e}"),
            );
        }
    };
    match pool::with_rw(db_path, |db| {
        indexed_fs::copy_assets_to_folders(db.conn_mut(), db_path, &req.asset_ids, &req.folder_ids)
    }) {
        Ok(created) => json_ok(&serde_json::json!({ "created": created })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

fn indexed_delete_plan_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: DeletePlanReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("request_json 解析失败: {e}"),
            );
        }
    };
    match pool::with_ro(db_path, |db| {
        indexed_fs::plan_indexed_delete(
            db.conn(),
            db_path,
            &req.asset_ids,
            req.context_folder_id.as_deref(),
        )
    }) {
        Ok(p) => {
            let cands: Vec<CandidateFolderDto> = p
                .candidate_folders
                .into_iter()
                .map(|c| CandidateFolderDto {
                    id: c.id,
                    name: c.name,
                })
                .collect();
            json_ok(&serde_json::json!({
                "isIndexedLibrary": p.is_indexed_library,
                "needsConfirm": p.needs_confirm,
                "affectedCount": p.affected_count,
                "sampleFileName": p.sample_file_name,
                "sourceFolderId": p.source_folder_id,
                "sourceFolderName": p.source_folder_name,
                "candidateFolders": cands,
            }))
        }
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

fn indexed_relocate_and_detach_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: RelocateDetachReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("request_json 解析失败: {e}"),
            );
        }
    };
    match pool::with_rw(db_path, |db| {
        indexed_fs::relocate_and_detach_assets(
            db.conn_mut(),
            db_path,
            &req.asset_ids,
            &req.target_folder_id,
            req.detach_folder_id.as_deref(),
        )
    }) {
        Ok(moved) => json_ok(&serde_json::json!({ "moved": moved })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

fn import_check_indexed_dups_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: CheckImportDupsReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("request_json 解析失败: {e}"),
            );
        }
    };
    match pool::with_ro(db_path, |db| {
        indexed_fs::check_indexed_import_dups(
            db.conn(),
            db_path,
            &req.paths,
            req.target_folder_id.as_deref(),
        )
    }) {
        Ok(p) => json_ok(&serde_json::json!({
            "needsConfirm": p.needs_confirm,
            "duplicateCount": p.duplicate_count,
            "sampleFileName": p.sample_file_name,
            "targetFolderName": p.target_folder_name,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 异步预检索引库“添加到文件夹”是否会形成多文件夹归属。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_assign_plan_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            indexed_assign_plan_sync(&db, &req)
        })
    })
}

/// 异步在索引库中将素材复制到目标文件夹（每个文件夹保存一份独立文件）。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_copy_to_folders_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            indexed_copy_to_folders_sync(&db, &req)
        })
    })
}

/// 异步预检索引库删除/移除是否命中“真实路径文件被其他文件夹引用”。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_delete_plan_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            indexed_delete_plan_sync(&db, &req)
        })
    })
}

/// 异步将索引库中被多文件夹引用的真实原图迁入指定引用文件夹并解除原文件夹关联。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_indexed_relocate_and_detach_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            indexed_relocate_and_detach_sync(&db, &req)
        })
    })
}

/// 异步检查索引库导入到目标文件夹前是否存在已在其他文件夹入库的重复图片。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_import_check_indexed_dups_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            import_check_indexed_dups_sync(&db, &req)
        })
    })
}
