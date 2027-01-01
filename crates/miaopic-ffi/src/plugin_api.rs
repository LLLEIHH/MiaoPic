//! Sidecar 插件体系异步 C ABI 导出入口（发现 / 执行与取消 / 导入与预检 / 卸载 / 设置 / 清理）。

use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{dispatch_db_str, ffi_try, opt_path, req_cstr, SendPtr};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::plugin_mgmt_ops;
use crate::plugin_ops;
use crate::plugin_store_ops;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_list_async(
    handle: *const MiaoEngineHandle, request_id: u64, request_json: *const c_char, db_path: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (req, db) = (req_cstr(request_json, "request_json")?, opt_path(db_path, "db_path")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || plugin_ops::plugin_list_sync(&req, db.as_deref())))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_run_action_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, req) = (opt_path(db_path, "db_path")?, req_cstr(request_json, "request_json")?);
        let _ = plugin_ops::preregister_plugin_cancel(request_id);
        let res = dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            plugin_ops::plugin_run_action_with_req_id(request_id, db.as_deref(), &req, None)
        });
        if res.code != MiaoFfiErrorCode::Ok {
            plugin_ops::unregister_plugin_cancel(request_id);
        }
        Ok(res)
    })
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_plugin_run_action_with_events_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let engine = MiaoEngineHandle::lookup(handle)?;
        let (db, req) = (opt_path(db_path, "db_path")?, req_cstr(request_json, "request_json")?);
        let shutting_down = engine.shutting_down_flag();
        let ev_ud = SendPtr::new(event_user_data);
        let progress_cb: Option<miaopic_core::plugin::ProgressCallback> = event_cb.map(|cb| {
            let cb_fn: miaopic_core::plugin::ProgressCallback = Arc::new(move |pct, msg| {
                if shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                let payload = serde_json::json!({
                    "requestId": request_id,
                    "percent": pct,
                    "message": msg,
                });
                if let Ok(json_s) = serde_json::to_string(&payload) {
                    if let (Ok(ev_c), Ok(json_c)) =
                        (CString::new("plugin:progress"), CString::new(json_s))
                    {
                        cb(ev_c.as_ptr(), json_c.as_ptr(), ev_ud.as_ptr());
                    }
                }
            });
            cb_fn
        });

        let _ = plugin_ops::preregister_plugin_cancel(request_id);
        let res = dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            plugin_ops::plugin_run_action_with_req_id(request_id, db.as_deref(), &req, progress_cb)
        });
        if res.code != MiaoFfiErrorCode::Ok {
            plugin_ops::unregister_plugin_cancel(request_id);
        }
        Ok(res)
    })
}

#[no_mangle]
pub extern "C" fn miaopic_plugin_cancel_action(request_id: u64) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| plugin_ops::cancel_plugin_action(request_id))).unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_inspect_source_async(
    handle: *const MiaoEngineHandle, request_id: u64, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let req = req_cstr(request_json, "request_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || plugin_mgmt_ops::plugin_inspect_source_sync(&req)))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_import_async(
    handle: *const MiaoEngineHandle, request_id: u64, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let req = req_cstr(request_json, "request_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || plugin_mgmt_ops::plugin_import_sync(&req)))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_uninstall_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, req) = (opt_path(db_path, "db_path")?, req_cstr(request_json, "request_json")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || plugin_mgmt_ops::plugin_uninstall_sync(db.as_deref(), &req)))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_save_settings_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, plugin_mgmt_ops::plugin_save_settings_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_asset_meta_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, asset_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, asset_id, "asset_id", callback, user_data, plugin_ops::plugin_asset_meta_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_cleanup_data_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, plugin_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, plugin_id, "plugin_id", callback, user_data, plugin_ops::plugin_cleanup_data_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_store_register_progress_listener(
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        plugin_store_ops::set_progress_listener(event_cb, event_user_data as usize);
    }));
}

#[no_mangle]
pub extern "C" fn miaopic_plugin_store_cancel_download() -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(plugin_store_ops::cancel_download))
        .unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_store_fetch_catalog_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let req = req_cstr(request_json, "request_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            plugin_store_ops::plugin_store_fetch_catalog_sync(&req)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_store_install_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let req = req_cstr(request_json, "request_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            plugin_store_ops::plugin_store_install_sync(&req)
        }))
    })
}
