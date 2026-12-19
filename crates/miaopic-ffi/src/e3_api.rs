//! E3 C ABI 导出入口：Diff 审批提案、受控词表与建议标签审核池、近似废片聚类与安全选优。

use std::ffi::{c_char, c_void};

use crate::e3_ops;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, opt_cstr, req_cstr, req_path};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_list_proposals_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    status_filter: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let st = opt_cstr(status_filter, "status_filter")?;
        let cap = if limit == 0 { 30 } else { limit.clamp(1, 200) as usize };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e3_ops::e3_list_proposals_sync(&db, st.as_deref(), cap)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_approve_proposal_async(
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
            e3_ops::e3_approve_proposal_sync(&db, read_only, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_reject_proposal_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    proposal_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let pid = req_cstr(proposal_id, "proposal_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e3_ops::e3_reject_proposal_sync(&db, &pid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_list_suggested_tags_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    status_filter: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let st = opt_cstr(status_filter, "status_filter")?;
        let cap = if limit == 0 { 100 } else { limit.clamp(1, 500) as usize };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e3_ops::e3_list_suggested_tags_sync(&db, st.as_deref(), cap)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_resolve_suggested_tag_async(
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
            e3_ops::e3_resolve_suggested_tag_sync(&db, read_only, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_get_taxonomy_policy_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e3_ops::e3_get_taxonomy_policy_sync(&db)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_set_taxonomy_policy_async(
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
            e3_ops::e3_set_taxonomy_policy_sync(&db, read_only, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_scan_culling_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    options_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let opts = opt_cstr(options_json, "options_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e3_ops::e3_scan_culling_sync(&db, opts.as_deref())
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e3_apply_culling_action_async(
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
            e3_ops::e3_apply_culling_action_sync(&db, read_only, &raw)
        }))
    })
}
