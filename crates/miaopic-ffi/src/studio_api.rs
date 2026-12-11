//! MiaoPic v3 Studio 扩展 C ABI 导出（全库去重 / 库洞察 / 空间批注 / 批量转码）。

use std::ffi::{c_char, c_void};

use crate::error::MiaoFfiResult;
use crate::ffi_util::{dispatch_db, dispatch_db_cache_req, dispatch_db_str};
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;
use crate::studio_ops;

#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_scan_duplicates_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, cache_root: *const c_char,
    request_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_cache_req(handle, request_id, db_path, cache_root, request_json, true, callback, user_data, studio_ops::scan_duplicates_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_library_insights_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db(handle, request_id, db_path, callback, user_data, studio_ops::library_insights_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_annotations_list_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, asset_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, asset_id, "asset_id", callback, user_data, studio_ops::annotations_list_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_annotation_add_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, studio_ops::annotation_add_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_annotation_update_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, studio_ops::annotation_update_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_annotation_delete_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, annotation_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, annotation_id, "annotation_id", callback, user_data, studio_ops::annotation_delete_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_studio_batch_export_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, studio_ops::batch_export_sync)
}
