//! Step 1.6 自由白板（Moodboard）C ABI 导出入口。

use std::ffi::{c_char, c_void, CStr};

use crate::board_geo;
use crate::board_ops;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{
    dispatch_db_2str, dispatch_db_str, ffi_try, opt_cstr, req_cstr, req_path,
};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_create_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, name: *const c_char,
    folder_id: *const c_char, bg_style: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, n, fid, bg) = (
            req_path(db_path, "db_path")?,
            req_cstr(name, "name")?,
            opt_cstr(folder_id, "folder_id")?,
            opt_cstr(bg_style, "bg_style")?,
        );
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_create_sync(&db, &n, fid.as_deref(), bg.as_deref())
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_rename_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, board_id: *const c_char,
    new_name: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, board_id, "board_id", new_name, "new_name", callback, user_data, board_ops::board_rename_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_delete_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, board_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, board_id, "board_id", callback, user_data, board_ops::board_delete_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_load_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, board_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, board_id, "board_id", callback, user_data, board_ops::board_load_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_commit_patch_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, board_id: *const c_char,
    patch_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, board_id, "board_id", patch_json, "patch_json", callback, user_data, board_ops::board_commit_patch_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_commit_patch_sync(
    db_path: *const c_char, board_id: *const c_char, patch_json: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, bid, patch) = (req_path(db_path, "db_path")?, req_cstr(board_id, "board_id")?, req_cstr(patch_json, "patch_json")?);
        Ok(board_ops::board_commit_patch_sync(&db, &bid, &patch))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_export_mboard_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, board_id: *const c_char,
    output_path: *const c_char, include_originals: bool, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, bid, out) = (req_path(db_path, "db_path")?, req_cstr(board_id, "board_id")?, req_path(output_path, "output_path")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_export_mboard_sync(&db, &bid, &out, include_originals)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_referenced_for_assets_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, asset_ids_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, asset_ids_json, "asset_ids_json", callback, user_data, board_ops::board_referenced_for_assets_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_geometry_op(req_json: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        if req_json.is_null() {
            return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "req_json 不能为空"));
        }
        let s = CStr::from_ptr(req_json)
            .to_str()
            .map_err(|_| MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "req_json 不是合法 UTF-8"))?;
        Ok(board_geo::board_geometry_op_sync(s))
    })
}
