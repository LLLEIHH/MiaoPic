//! Step 1.4 Omni-Bar 检索与智能文件夹 C ABI 导出入口。

use std::ffi::{c_char, c_void, CStr};

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{dispatch_db_2str, dispatch_db_str, ffi_try};
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;
use crate::search_ops;

#[no_mangle]
pub unsafe extern "C" fn miaopic_search_parse(query_text: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        let text = if query_text.is_null() {
            ""
        } else {
            CStr::from_ptr(query_text)
                .to_str()
                .map_err(|_| MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "query_text 不是合法 UTF-8"))?
        };
        Ok(search_ops::parse_query_sync(text))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_create_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, name: *const c_char,
    query_text: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, name, "name", query_text, "query_text", callback, user_data, search_ops::smart_folder_create_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_rename_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, id: *const c_char,
    new_name: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, id, "id", new_name, "new_name", callback, user_data, search_ops::smart_folder_rename_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_update_query_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, id: *const c_char,
    query_text: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, id, "id", query_text, "query_text", callback, user_data, search_ops::smart_folder_update_query_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_smart_folder_delete_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, id, "id", callback, user_data, search_ops::smart_folder_delete_sync)
}
