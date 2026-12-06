//! Step 1.4 Omni-Bar 检索与智能文件夹 C ABI 导出入口。

use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;

use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::req_cstr;
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;
use crate::search_ops;

/// 纯内存同步解析 Omni-Bar 查询词元（供 UI 胶囊、语法警告与色点预览实时渲染）。
///
/// # Safety
/// `query_text` 可为空或有效 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_search_parse(query_text: *const c_char) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let text = if query_text.is_null() {
            ""
        } else {
            match CStr::from_ptr(query_text).to_str() {
                Ok(s) => s,
                Err(_) => {
                    return MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        "query_text 不是合法 UTF-8",
                    );
                }
            }
        };
        search_ops::parse_query_sync(text)
    })
}

/// 异步执行 Omni-Bar 检索（jieba FTS5 + 字段指令与作用域）。
///
/// # Safety
/// `handle`、`db_path`、`req_json` 须有效；`user_data` 须在回调完成前存活。
#[no_mangle]
pub unsafe extern "C" fn miaopic_search_assets_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    req_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let req = match req_cstr(req_json, "req_json") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            search_ops::search_assets_sync(&db, &req)
        })
    })
}

/// 异步列出全部智能文件夹及实时命中计数。
///
/// # Safety
/// `handle`、`db_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_list_async(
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
            search_ops::smart_folder_list_sync(&db)
        })
    })
}

/// 异步保存查询为智能文件夹（校验 AST 可执行性，非法规则自动拒绝）。
///
/// # Safety
/// `handle`、`db_path`、`name`、`query_text` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_create_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    name: *const c_char,
    query_text: *const c_char,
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
        let q = match req_cstr(query_text, "query_text") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            search_ops::smart_folder_create_sync(&db, &n, &q)
        })
    })
}

/// 异步重命名智能文件夹。
///
/// # Safety
/// `handle`、`db_path`、`id`、`new_name` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_rename_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    id: *const c_char,
    new_name: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let sf_id = match req_cstr(id, "id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        let nn = match req_cstr(new_name, "new_name") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            search_ops::smart_folder_rename_sync(&db, &sf_id, &nn)
        })
    })
}

/// 异步更新智能文件夹查询条件。
///
/// # Safety
/// `handle`、`db_path`、`id`、`query_text` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_update_query_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    id: *const c_char,
    query_text: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let sf_id = match req_cstr(id, "id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        let q = match req_cstr(query_text, "query_text") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            search_ops::smart_folder_update_query_sync(&db, &sf_id, &q)
        })
    })
}

/// 异步删除智能文件夹。
///
/// # Safety
/// `handle`、`db_path`、`id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_delete_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(s) => PathBuf::from(s),
            Err(r) => return r,
        };
        let sf_id = match req_cstr(id, "id") {
            Ok(s) => s,
            Err(r) => return r,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            search_ops::smart_folder_delete_sync(&db, &sf_id)
        })
    })
}
