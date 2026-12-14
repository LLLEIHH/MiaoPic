//! M2 内置 AI 对话侧边栏、VLM 批量视觉整理、语义向量索引与自然语言检索 C ABI 导出入口。

use std::ffi::{c_char, c_void};

use crate::ai_m2_ops;
use crate::ai_mcp_ops;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, opt_cstr, req_cstr, req_path};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_register_event_listener(
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ai_mcp_ops::set_event_listener(event_cb, event_user_data as usize);
    }));
}

#[no_mangle]
pub extern "C" fn miaopic_ai_cancel_bg_task() -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(ai_m2_ops::cancel_bg_task))
        .unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_chat_list_sessions_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::chat_list_sessions_sync(&db)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_chat_create_session_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    title: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let t = opt_cstr(title, "title")?.unwrap_or_default();
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::chat_create_session_sync(&db, &t)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_chat_delete_session_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    session_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let sid = req_cstr(session_id, "session_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::chat_delete_session_sync(&db, &sid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_chat_list_messages_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    session_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let sid = req_cstr(session_id, "session_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::chat_list_messages_sync(&db, &sid)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_chat_send_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    read_only: bool,
    session_id: *const c_char,
    user_text: *const c_char,
    attach_images: bool,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        let sid = req_cstr(session_id, "session_id")?;
        let txt = req_cstr(user_text, "user_text")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::chat_send_sync(&dir, &db, read_only, &sid, &txt, attach_images)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_vision_batch_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    read_only: bool,
    mode: *const c_char,
    asset_ids_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        let m = req_cstr(mode, "mode")?;
        let ids = req_cstr(asset_ids_json, "asset_ids_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::vision_batch_sync(&dir, &db, read_only, &m, &ids)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_build_semantic_index_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    read_only: bool,
    asset_ids_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        let ids = opt_cstr(asset_ids_json, "asset_ids_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::build_semantic_index_sync(&dir, &db, read_only, ids.as_deref())
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_semantic_stats_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::semantic_stats_sync(&dir, &db)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ai_nl_search_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    natural_query: *const c_char,
    folder_id: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        let nq = req_cstr(natural_query, "natural_query")?;
        let fid = opt_cstr(folder_id, "folder_id")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            ai_m2_ops::nl_search_sync(&dir, &db, &nq, fid.as_deref(), limit.clamp(1, 200) as usize)
        }))
    })
}
