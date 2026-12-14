//! M3 C ABI 导出入口：ComfyUI 模板注册表、统一生图/修图、衍生血缘查询与外部 MCP Client 管理。

use std::ffi::{c_char, c_void};

use crate::ai_m3_ops;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, req_cstr, req_path};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[no_mangle]
pub unsafe extern "C" fn miaopic_comfy_list_templates_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m3_ops::comfy_list_templates_sync(&db)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_comfy_upsert_template_async(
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
            ai_m3_ops::comfy_upsert_template_sync(&db, read_only, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_comfy_delete_template_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    template_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let tid = req_cstr(template_id, "template_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m3_ops::comfy_delete_template_sync(&db, read_only, &tid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_generate_image_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    read_only: bool,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        let req = req_cstr(request_json, "request_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m3_ops::generate_image_sync(&dir, &db, read_only, &req)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_list_lineage_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    asset_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let aid = req_cstr(asset_id, "asset_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m3_ops::list_lineage_sync(&db, &aid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ext_mcp_save_server_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    payload_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let raw = req_cstr(payload_json, "payload_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m3_ops::ext_mcp_save_server_sync(&dir, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ext_mcp_delete_server_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    server_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let sid = req_cstr(server_id, "server_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m3_ops::ext_mcp_delete_server_sync(&dir, &sid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ext_mcp_test_server_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    server_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let sid = req_cstr(server_id, "server_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m3_ops::ext_mcp_test_server_sync(&dir, &sid)
        }))
    })
}
