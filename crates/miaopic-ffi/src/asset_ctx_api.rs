//! 素材右键菜单高频扩展操作 C ABI 异步导出（重命名 / 刷新缩略图 / pHash 相似图 / 发送到白板）。

use std::ffi::{c_char, c_void};
use std::path::PathBuf;

use crate::asset_ctx_ops;
use crate::error::{ffi_catch_unwind, MiaoFfiResult};
use crate::library::req_cstr;
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

/// 异步执行单图或批量重命名（同步磁盘文件、SQLite 记录与 FTS5 索引）。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_rename_async(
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
            asset_ctx_ops::assets_rename_sync(&db, &req)
        })
    })
}

/// 异步强制刷新所选素材的缩略图、预览缓存、主色调与 pHash。
///
/// # Safety
/// `handle`、`db_path`、`cache_root`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_refresh_thumbs_async(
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
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            asset_ctx_ops::assets_refresh_thumbs_sync(&db, &cache, &req)
        })
    })
}

/// 异步执行基于 64-bit 感知哈希（pHash）的相似图片反查。
///
/// # Safety
/// `handle`、`db_path`、`cache_root`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_find_similar_async(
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
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            asset_ctx_ops::assets_find_similar_sync(&db, &cache, &req)
        })
    })
}

/// 异步将素材直接追加到任意自由白板（自动去重并排布到现有节点右侧）。
///
/// # Safety
/// `handle`、`db_path`、`board_id`、`asset_ids_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_append_assets_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    board_id: *const c_char,
    asset_ids_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let bid = match req_cstr(board_id, "board_id") {
            Ok(v) => v,
            Err(err) => return err,
        };
        let ids_json = match req_cstr(asset_ids_json, "asset_ids_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            asset_ctx_ops::board_append_assets_sync(&db, &bid, &ids_json)
        })
    })
}

/// 异步执行软件内置单图/批量图片格式转换与 HDR→SDR（支持原图目录 / 另存为 / 覆盖原图）。
///
/// # Safety
/// `handle`、`db_path`、`cache_root`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_convert_format_async(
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
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            asset_ctx_ops::assets_convert_format_sync(&db, &cache, &req)
        })
    })
}
