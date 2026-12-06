//! Step 2.2 多库托管初始化与增量同步异步 C ABI 导出入口。

use std::ffi::{c_char, c_void};
use std::path::PathBuf;

use crate::error::{ffi_catch_unwind, MiaoFfiResult};
use crate::library::{opt_cstr, req_cstr};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

/// 异步查询当前库同步状态及持久化同步配置。
///
/// # Safety
/// `handle` 与 `db_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_sync_status_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::sync_ops::sync_status_sync(&db)
        })
    })
}

/// 异步保存增量同步配置（可顺带为新建库初始化托管根目录以启用同步）。
///
/// # Safety
/// `handle`、`db_path` 与 `request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_sync_configure_async(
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
            crate::sync_ops::sync_configure_sync(&db, &req)
        })
    })
}

/// 异步为当前素材库确保存在托管根目录（`<lib_dir>/assets`）。
///
/// # Safety
/// `handle` 与 `db_path` 须有效；`name_hint` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_library_ensure_managed_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    name_hint: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let hint = match opt_cstr(name_hint, "name_hint") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::sync_ops::ensure_managed_root_sync(&db, hint.as_deref())
        })
    })
}

/// 异步为当前素材库确保存在索引根目录（直接以 `<lib_dir>` 为根、文件夹名为库名）。
///
/// # Safety
/// `handle` 与 `db_path` 须有效；`name_hint` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_library_ensure_indexed_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    name_hint: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let hint = match opt_cstr(name_hint, "name_hint") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::sync_ops::ensure_indexed_root_sync(&db, hint.as_deref())
        })
    })
}

/// 异步初始化或加入 NAS 共享索引素材库（本机 `db_path` 绑定 NAS 共享根目录 `nas_dir`，协同目录 `<nas_dir>/.miaopic-sync`）。
///
/// # Safety
/// `handle`、`db_path` 与 `nas_dir` 须有效；`name_hint` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_library_init_nas_shared_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    nas_dir: *const c_char,
    name_hint: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let nas = match req_cstr(nas_dir, "nas_dir") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let hint = match opt_cstr(name_hint, "name_hint") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::sync_ops::init_nas_shared_sync(&db, &nas, hint.as_deref())
        })
    })
}

/// 异步执行一次完整的双向增量同步（OpLog Pull -> 字段级 LWW 合并 -> Push -> CAS 缩略图与原图同步）。
///
/// # Safety
/// `handle`、`db_path`、`cache_root` 须有效；`request_json` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_sync_now_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    cache_root: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let cache = match req_cstr(cache_root, "cache_root") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let req = match opt_cstr(request_json, "request_json") {
            Ok(v) => v.unwrap_or_default(),
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::sync_ops::sync_now_sync(&db, &cache, &req)
        })
    })
}

/// 瘦客户端按需下载单张原图并校验 BLAKE3 完整性。
///
/// # Safety
/// `handle`、`db_path`、`asset_id` 须有效；`request_json` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_sync_fetch_original_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    asset_id: *const c_char,
    request_json: *const c_char,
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
        let req = match opt_cstr(request_json, "request_json") {
            Ok(v) => v.unwrap_or_default(),
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            crate::sync_ops::sync_fetch_original_sync(&db, &aid, &req)
        })
    })
}
