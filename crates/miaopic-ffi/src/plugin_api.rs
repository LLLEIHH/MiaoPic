//! Sidecar 插件体系异步 C ABI 导出入口（发现 / 执行与取消 / 导入与预检 / 卸载 / 设置 / 清理）。

use std::ffi::{c_char, c_void};
use std::path::PathBuf;

use crate::error::{ffi_catch_unwind, MiaoFfiResult};
use crate::library::{opt_cstr, req_cstr};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

unsafe fn parse_opt_path(ptr: *const c_char, name: &str) -> Result<Option<PathBuf>, MiaoFfiResult> {
    opt_cstr(ptr, name).map(|opt| opt.map(PathBuf::from))
}

/// 异步扫描插件目录并返回已发现插件清单、Omni-Bar 扩展字段及 ImageMagick Tier 2 状态。
///
/// # Safety
/// `handle` 须有效；`request_json` 须为非空 UTF-8 JSON；`db_path` 可空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_list_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    request_json: *const c_char,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        let db = match parse_opt_path(db_path, "db_path") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_ops::plugin_list_sync(&req, db.as_deref())
        })
    })
}

/// 在隔离 Sidecar 进程中异步执行指定插件动作（Job Object + 超时/取消熔断 + 权限矩阵校验）。
///
/// # Safety
/// `handle` 须有效；`request_json` 须为非空 UTF-8 JSON；`db_path` 可空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_run_action_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match parse_opt_path(db_path, "db_path") {
            Ok(v) => v,
            Err(err) => return err,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_ops::plugin_run_action_with_req_id(request_id, db.as_deref(), &req)
        })
    })
}

/// 原子中止正在运行的插件动作（触发隔离进程树立即终止）。
#[no_mangle]
pub extern "C" fn miaopic_plugin_cancel_action(request_id: u64) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::plugin_ops::cancel_plugin_action(request_id)
    }))
    .unwrap_or(false)
}

/// 异步预检插件源（`.mplugin` / `.zip` / `manifest.json` / 插件目录），返回清单、权限与冲突状态。
///
/// # Safety
/// `handle` 须有效；`request_json` 须为非空 UTF-8 JSON。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_inspect_source_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_mgmt_ops::plugin_inspect_source_sync(&req)
        })
    })
}

/// 异步导入/升级插件包或插件目录至用户插件目录（原子暂存替换，防 Zip Slip）。
///
/// # Safety
/// `handle` 须有效；`request_json` 须为非空 UTF-8 JSON。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_import_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_mgmt_ops::plugin_import_sync(&req)
        })
    })
}

/// 异步卸载第三方插件目录并可选清理其在当前素材库中的 KV 与扩展元数据。
///
/// # Safety
/// `handle` 须有效；`request_json` 须为非空 UTF-8 JSON；`db_path` 可空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_uninstall_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match parse_opt_path(db_path, "db_path") {
            Ok(v) => v,
            Err(err) => return err,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_mgmt_ops::plugin_uninstall_sync(db.as_deref(), &req)
        })
    })
}

/// 异步持久化插件声明式设置至当前素材库 `plugin_kv["settings"]`。
///
/// # Safety
/// `handle` 须有效；`db_path` 与 `request_json` 须为非空 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_save_settings_async(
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
            Err(err) => return err,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_mgmt_ops::plugin_save_settings_sync(&db, &req)
        })
    })
}

/// 异步读取指定素材的全部插件扩展元数据（`plugin_asset_meta`）。
///
/// # Safety
/// `handle` 须有效；`db_path` 与 `asset_id` 须为非空 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_asset_meta_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    asset_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let aid = match req_cstr(asset_id, "asset_id") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_ops::plugin_asset_meta_sync(&db, &aid)
        })
    })
}

/// 异步配置或重新探测全局 ImageMagick Tier 2 Sidecar 并持久化配置至 `plugin_kv`。
///
/// # Safety
/// `handle` 须有效；`request_json` 须为非空 UTF-8 JSON；`db_path` 可空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_configure_magick_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match parse_opt_path(db_path, "db_path") {
            Ok(v) => v,
            Err(err) => return err,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_ops::plugin_configure_magick_sync(db.as_deref(), &req)
        })
    })
}

/// 异步清理指定插件的隔离 KV 与扩展元数据记录。
///
/// # Safety
/// `handle` 须有效；`db_path` 与 `plugin_id` 须为非空 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_plugin_cleanup_data_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    plugin_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let pid = match req_cstr(plugin_id, "plugin_id") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::plugin_ops::plugin_cleanup_data_sync(&db, &pid)
        })
    })
}
