//! E4 C ABI 导出入口：ReferencePack 多模态参考包、Watch Inbox 外部目录监听与浏览器采集令牌。

use std::ffi::{c_char, c_void};

use crate::ai_mcp_ops;
use crate::e4_ops;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, opt_path, req_cstr, req_path};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_list_reference_packs_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let cap = if limit == 0 { 100 } else { limit.clamp(1, 500) as usize };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_list_reference_packs_sync(&db, cap)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_get_reference_pack_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    pack_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let pid = req_cstr(pack_id, "pack_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_get_reference_pack_sync(&db, &pid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_save_reference_pack_async(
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
            e4_ops::e4_save_reference_pack_sync(&db, read_only, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_delete_reference_pack_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    pack_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let pid = req_cstr(pack_id, "pack_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_delete_reference_pack_sync(&db, read_only, &pid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_sync_pack_from_board_async(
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
            e4_ops::e4_sync_pack_from_board_sync(&db, read_only, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_export_reference_pack_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    payload_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let raw = req_cstr(payload_json, "payload_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_export_reference_pack_sync(&db, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_feed_pack_to_comfyui_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    read_only: bool,
    payload_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let cfg = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        let raw = req_cstr(payload_json, "payload_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_feed_pack_to_comfyui_sync(&cfg, &db, read_only, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_list_watch_inboxes_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_list_watch_inboxes_sync(&db)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_save_watch_inbox_async(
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
            e4_ops::e4_save_watch_inbox_sync(&db, read_only, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_delete_watch_inbox_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    rule_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let rid = req_cstr(rule_id, "rule_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_delete_watch_inbox_sync(&db, read_only, &rid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_reload_watch_inboxes_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = opt_path(db_path, "db_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_reload_watch_inboxes_sync(db.as_deref(), read_only)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_scan_watch_inbox_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    rule_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let rid = req_cstr(rule_id, "rule_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e4_ops::e4_scan_watch_inbox_sync(&db, read_only, &rid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e4_rotate_ingest_token_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let cfg = req_path(config_dir, "config_dir")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::rotate_ingest_token_sync(&cfg)
        }))
    })
}
