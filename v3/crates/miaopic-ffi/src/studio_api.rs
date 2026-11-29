//! MiaoPic v3 Studio 扩展 C ABI 导出（全库去重 / 库洞察 / 空间批注 / 批量转码 / 像素吸管）。

use std::ffi::{c_char, c_void};
use std::path::PathBuf;

use crate::error::{ffi_catch_unwind, MiaoFfiResult};
use crate::library::{opt_cstr, req_cstr};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;
use crate::studio_ops;

/// 异步扫描全库精确重复（BLAKE3）或视觉相似组（pHash）。
///
/// # Safety
/// `handle`、`db_path`、`cache_root` 须有效；`request_json` 可空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_scan_duplicates_async(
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
            studio_ops::scan_duplicates_sync(&db, &cache, &req)
        })
    })
}

/// 异步统计素材库存储、格式分布、分辨率分层、健康度与高频标签洞察。
///
/// # Safety
/// `handle`、`db_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_library_insights_async(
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
            studio_ops::library_insights_sync(&db)
        })
    })
}

/// 异步列出单张素材的全部空间图钉批注。
///
/// # Safety
/// `handle`、`db_path`、`asset_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_annotations_list_async(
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
            studio_ops::annotations_list_sync(&db, &aid)
        })
    })
}

/// 异步新增一条图像空间图钉批注。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_annotation_add_async(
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
            studio_ops::annotation_add_sync(&db, &req)
        })
    })
}

/// 异步更新一条图像空间图钉批注。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_annotation_update_async(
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
            studio_ops::annotation_update_sync(&db, &req)
        })
    })
}

/// 异步删除一条图像空间图钉批注。
///
/// # Safety
/// `handle`、`db_path`、`annotation_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_annotation_delete_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    annotation_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        let aid = match req_cstr(annotation_id, "annotation_id") {
            Ok(v) => v,
            Err(err) => return err,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            studio_ops::annotation_delete_sync(&db, &aid)
        })
    })
}

/// 异步执行批量转码、缩放与模板重命名导出。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_batch_export_async(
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
            studio_ops::batch_export_sync(&db, &req)
        })
    })
}

/// 同步采样原图指定归一化坐标 `(norm_x, norm_y)` 的精确像素色值（HEX / RGB / HSL）。
///
/// # Safety
/// `source_path` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_sample_pixel_sync(
    source_path: *const c_char,
    norm_x: f64,
    norm_y: f64,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let path = match req_cstr(source_path, "source_path") {
            Ok(v) => PathBuf::from(v),
            Err(err) => return err,
        };
        studio_ops::sample_pixel_sync(&path, norm_x, norm_y)
    })
}
