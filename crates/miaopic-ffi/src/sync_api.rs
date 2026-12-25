//! Step 2.2 多库托管初始化与增量同步异步 C ABI 导出入口。

use std::ffi::{c_char, c_void};

use crate::error::MiaoFfiResult;
use crate::ffi_util::{
    dispatch_db, dispatch_db_cache_req, dispatch_db_str, ffi_try, opt_cstr, req_cstr, req_path,
};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;
use crate::sync_ops;

#[no_mangle]
pub unsafe extern "C" fn miaopic_sync_status_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db(handle, request_id, db_path, callback, user_data, sync_ops::sync_status_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_sync_configure_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, sync_ops::sync_configure_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_library_ensure_managed_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, name_hint: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, hint) = (req_path(db_path, "db_path")?, opt_cstr(name_hint, "name_hint")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || sync_ops::ensure_managed_root_sync(&db, hint.as_deref())))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_library_ensure_indexed_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, name_hint: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, hint) = (req_path(db_path, "db_path")?, opt_cstr(name_hint, "name_hint")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || sync_ops::ensure_indexed_root_sync(&db, hint.as_deref())))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_library_init_nas_shared_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, nas_dir: *const c_char,
    name_hint: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, nas, hint) = (req_path(db_path, "db_path")?, req_path(nas_dir, "nas_dir")?, opt_cstr(name_hint, "name_hint")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || sync_ops::init_nas_shared_sync(&db, &nas, hint.as_deref())))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_sync_now_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, cache_root: *const c_char,
    request_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_cache_req(handle, request_id, db_path, cache_root, request_json, true, callback, user_data, sync_ops::sync_now_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_sync_fetch_original_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, asset_id: *const c_char,
    request_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, aid, req) = (req_path(db_path, "db_path")?, req_cstr(asset_id, "asset_id")?, opt_cstr(request_json, "request_json")?.unwrap_or_default());
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || sync_ops::sync_fetch_original_sync(&db, &aid, &req)))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_nas_trash_status_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db(handle, request_id, db_path, callback, user_data, sync_ops::nas_trash_status_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_nas_trash_empty_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db(handle, request_id, db_path, callback, user_data, sync_ops::nas_trash_empty_sync)
}
