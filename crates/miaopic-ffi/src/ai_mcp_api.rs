//! 内置 AI 配置中心、MCP 服务控制、实时桌面上下文与批次撤销 C ABI 导出入口。

use std::ffi::{c_char, c_void};

use crate::ai_mcp_ops;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, opt_path, req_cstr, req_path};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_load_config_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::load_config_sync(&dir)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_save_config_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    config_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let json = req_cstr(config_json, "config_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::save_config_sync(&dir, &json)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_set_provider_key_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    provider_id: *const c_char,
    api_key: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let pid = req_cstr(provider_id, "provider_id")?;
        let key = req_cstr(api_key, "api_key")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::set_provider_key_sync(&dir, &pid, &key)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_test_provider_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    provider_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let pid = req_cstr(provider_id, "provider_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::test_provider_sync(&dir, &pid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_mcp_start_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    read_only: bool,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = opt_path(db_path, "db_path")?;
        let ev_ud = event_user_data as usize;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::start_mcp_server_sync(&dir, db.as_deref(), read_only, event_cb, ev_ud)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_mcp_stop_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, || {
            ai_mcp_ops::stop_mcp_server_sync()
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_mcp_rotate_token_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::rotate_mcp_token_sync(&dir)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_mcp_sync_ui_context(context_json: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        let json = req_cstr(context_json, "context_json")?;
        Ok(ai_mcp_ops::sync_ui_context_sync(&json))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_agent_resolve_confirm(
    request_id: *const c_char,
    approved: bool,
) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        req_cstr(request_id, "request_id")
            .map(|id| ai_mcp_ops::resolve_confirm(&id, approved))
            .unwrap_or(false)
    }))
    .unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_list_batches_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::list_batches_sync(&db, limit as usize)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_undo_batch_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    batch_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let bid = req_cstr(batch_id, "batch_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_mcp_ops::undo_batch_sync(&db, read_only, &bid)
        }))
    })
}

/// 供轻量化 `miaopic-mcp.exe` 启动器动态加载执行的 stdio 桥接入口（复用 `miaopic_ffi.dll` 内核，避免重复打包）。
/// cbindgen:ignore
#[no_mangle]
pub extern "C" fn miaopic_mcp_run_stdio_cli() -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(miaopic_mcp::stdio_cli::run_from_env))
        .unwrap_or(1)
}
