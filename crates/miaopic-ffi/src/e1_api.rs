//! E1 C ABI 导出入口：AI/C2PA 后台补扫、版权溯源设置与素材叠放管理。

use std::ffi::{c_char, c_void};

use crate::e1_ops;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, opt_cstr, req_cstr, req_path};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_meta_rescan_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    asset_ids_json: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let ids_opt = opt_cstr(asset_ids_json, "asset_ids_json")?;
        let cap = if limit == 0 { 5000 } else { limit as usize };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e1_ops::rescan_ai_metadata_sync(&db, read_only, ids_opt.as_deref(), cap)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_set_provenance_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    asset_id: *const c_char,
    provenance_type: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let aid = req_cstr(asset_id, "asset_id")?;
        let prov = req_cstr(provenance_type, "provenance_type")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e1_ops::set_provenance_sync(&db, read_only, &aid, &prov)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_stack_get_detail_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    stack_id: *const c_char,
    asset_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let sid = opt_cstr(stack_id, "stack_id")?;
        let aid = opt_cstr(asset_id, "asset_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e1_ops::stack_get_detail_sync(&db, sid.as_deref(), aid.as_deref())
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_stack_mutate_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    payload_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let raw = req_cstr(payload_json, "payload_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e1_ops::stack_mutate_sync(&db, read_only, &raw)
        }))
    })
}
