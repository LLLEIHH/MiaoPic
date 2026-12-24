//! 素材右键菜单高频扩展操作 C ABI 异步导出（重命名 / 刷新缩略图 / pHash 相似图 / 发送到白板 / 格式转换）。

use std::ffi::{c_char, c_void};

use crate::asset_ctx_ops;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{dispatch_db_2str, dispatch_db_cache_req, dispatch_db_str};
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_rename_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, asset_ctx_ops::assets_rename_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_refresh_thumbs_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, cache_root: *const c_char,
    request_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_cache_req(handle, request_id, db_path, cache_root, request_json, false, callback, user_data, asset_ctx_ops::assets_refresh_thumbs_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_find_similar_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, cache_root: *const c_char,
    request_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_cache_req(handle, request_id, db_path, cache_root, request_json, false, callback, user_data, asset_ctx_ops::assets_find_similar_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_board_append_assets_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, board_id: *const c_char,
    asset_ids_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, board_id, "board_id", asset_ids_json, "asset_ids_json", callback, user_data, asset_ctx_ops::board_append_assets_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_convert_format_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, cache_root: *const c_char,
    request_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_cache_req(handle, request_id, db_path, cache_root, request_json, false, callback, user_data, asset_ctx_ops::assets_convert_format_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_pinterest_search_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, cache_root: *const c_char,
    request_json: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_cache_req(handle, request_id, db_path, cache_root, request_json, false, callback, user_data, asset_ctx_ops::assets_pinterest_search_sync)
}
