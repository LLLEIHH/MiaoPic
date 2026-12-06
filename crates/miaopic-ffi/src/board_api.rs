//! Step 1.6 自由白板（Moodboard）C ABI 导出入口。

use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;

use crate::board_geo;
use crate::board_ops;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::{opt_cstr, req_cstr};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

/// 异步列出全部白板摘要。
///
/// # Safety
/// `handle`、`db_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_list_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_list_sync(&db)
        })
    })
}

/// 异步新建白板。
///
/// # Safety
/// `handle`、`db_path`、`name` 须有效；`folder_id` 与 `bg_style` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_create_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    name: *const c_char,
    folder_id: *const c_char,
    bg_style: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let n = match req_cstr(name, "name") {
            Ok(s) => s,
            Err(r) => return r,
        };
        let fid = match opt_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let bg = match opt_cstr(bg_style, "bg_style") {
            Ok(v) => v,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_create_sync(&db, &n, fid.as_deref(), bg.as_deref())
        })
    })
}

/// 异步重命名白板。
///
/// # Safety
/// `handle`、`db_path`、`board_id`、`new_name` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_rename_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    board_id: *const c_char,
    new_name: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let bid = match req_cstr(board_id, "board_id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        let nn = match req_cstr(new_name, "new_name") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_rename_sync(&db, &bid, &nn)
        })
    })
}

/// 异步删除白板。
///
/// # Safety
/// `handle`、`db_path`、`board_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_delete_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    board_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let bid = match req_cstr(board_id, "board_id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_delete_sync(&db, &bid)
        })
    })
}

/// 异步加载单张白板元信息与全部节点。
///
/// # Safety
/// `handle`、`db_path`、`board_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_load_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    board_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let bid = match req_cstr(board_id, "board_id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_load_sync(&db, &bid)
        })
    })
}

/// 异步单事务提交白板脏节点增量补丁（含视口、背景、节点增改删与 FTS5 同步）。
///
/// # Safety
/// `handle`、`db_path`、`board_id`、`patch_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_commit_patch_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    board_id: *const c_char,
    patch_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let bid = match req_cstr(board_id, "board_id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        let patch = match req_cstr(patch_json, "patch_json") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_commit_patch_sync(&db, &bid, &patch)
        })
    })
}

/// 同步单事务提交白板脏节点增量补丁（用于窗口关闭 / 切换白板 / 销毁前确保数据落盘）。
///
/// # Safety
/// `db_path`、`board_id`、`patch_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_commit_patch_sync(
    db_path: *const c_char,
    board_id: *const c_char,
    patch_json: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let bid = match req_cstr(board_id, "board_id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        let patch = match req_cstr(patch_json, "patch_json") {
            Ok(s) => s,
            Err(r) => return r,
        };
        board_ops::board_commit_patch_sync(&db, &bid, &patch)
    })
}

/// 异步导出 `.mboard` 标准 ZIP 分享包。
///
/// # Safety
/// `handle`、`db_path`、`board_id`、`output_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_export_mboard_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    board_id: *const c_char,
    output_path: *const c_char,
    include_originals: bool,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let bid = match req_cstr(board_id, "board_id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        let out = match req_cstr(output_path, "output_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_export_mboard_sync(&db, &bid, &out, include_originals)
        })
    })
}

/// 异步查询引用指定素材 ID 列表的白板摘要（用于画廊删除前反向引用告警）。
///
/// # Safety
/// `handle`、`db_path`、`asset_ids_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_referenced_for_assets_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    asset_ids_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let ids = match req_cstr(asset_ids_json, "asset_ids_json") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            board_ops::board_referenced_for_assets_sync(&db, &ids)
        })
    })
}

/// 纯内存同步执行白板几何与图层运算（对齐 / PureRef 四种规格化 / 跨 Frame 重挂 / 分数索引 Z-Order）。
///
/// # Safety
/// `req_json` 须为有效 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_board_geometry_op(req_json: *const c_char) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if req_json.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "req_json 不能为空");
        }
        let s = match CStr::from_ptr(req_json).to_str() {
            Ok(v) => v,
            Err(_) => {
                return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "req_json 不是合法 UTF-8");
            }
        };
        board_geo::board_geometry_op_sync(s)
    })
}
