//! Step 1.2 C ABI 导出入口与异步阻塞池派发封装（素材库生命周期 / 导入 / 监听 / 离线卷）。

use std::ffi::{c_char, c_void};
use std::sync::atomic::Ordering;

use crate::clipboard_import;
use crate::eagle_import;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{
    dispatch_db, dispatch_db_2str, ffi_try, opt_cstr, opt_path, req_path,
};
use crate::import_ops;
use crate::library::{
    checkpoint_library_sync, close_library_sync, library_snapshot_sync, open_library_sync_for_gen,
    refresh_offline_sync, relocate_root_sync,
};
use crate::ffi_util::SendPtr;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};
use crate::watcher_ops;

/// 将同步库/IO 任务派发到 Tokio 阻塞池，完成后经 `callback` 切回 C++。
pub(crate) unsafe fn dispatch_blocking_async<F>(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
    work: F,
) -> MiaoFfiResult
where
    F: FnOnce() -> MiaoFfiResult + Send + 'static,
{
    let engine = match MiaoEngineHandle::lookup(handle) {
        Ok(e) => e,
        Err(err) => return err,
    };
    let Some(cb) = callback else {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "callback 不能为空");
    };
    let shutting_down = engine.shutting_down_flag();
    let ud = SendPtr(user_data);

    match engine.spawn_blocking_task(move || {
        let user_ptr = ud;
        if shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let res = ffi_catch_unwind(work);
        if !shutting_down.load(Ordering::SeqCst) {
            cb(request_id, res, user_ptr.0);
        } else {
            crate::error::free_ffi_result(res);
        }
    }) {
        Ok(()) => MiaoFfiResult::ok(),
        Err(err) => err,
    }
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_library_open_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, read_only: bool,
    force_takeover: bool, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let path = req_path(db_path, "db_path")?;
        // 派发前同步推进会话代次：任何排队中或先发的旧开库任务均会在 Rust 层被拒绝，避免陈旧切库拿错锁
        let req_gen = miaopic_core::db::sync_safety::begin_session_request();
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            open_library_sync_for_gen(&path, read_only, force_takeover, Some(req_gen))
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_library_close(
    handle: *const MiaoEngineHandle, db_path: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let path = opt_path(db_path, "db_path")?;
        let eng_arc = if handle.is_null() { None } else { MiaoEngineHandle::lookup(handle).ok() };
        Ok(close_library_sync(eng_arc.as_deref(), path.as_deref()))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_library_checkpoint_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db(handle, request_id, db_path, callback, user_data, checkpoint_library_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_library_snapshot_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, query_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let path = req_path(db_path, "db_path")?;
        let q = opt_cstr(query_json, "query_json")?.unwrap_or_default();
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            library_snapshot_sync(&path, &q)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_roots_refresh_offline_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db(handle, request_id, db_path, callback, user_data, refresh_offline_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_roots_relocate_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, root_id: *const c_char,
    new_root_path: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, root_id, "root_id", new_root_path, "new_root_path", callback, user_data, relocate_root_sync)
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_import_eagle_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, eagle_dir: *const c_char,
    display_name: *const c_char, include_deleted: bool, event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void, done_cb: MiaoFfiAsyncCallback, done_user_data: *mut c_void,
) -> MiaoFfiResult {
    eagle_import::import_eagle_async_impl(handle, request_id, db_path, eagle_dir, display_name, include_deleted, event_cb, event_user_data, done_cb, done_user_data)
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_import_paths_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    event_cb: MiaoFfiEventCallback, event_user_data: *mut c_void, done_cb: MiaoFfiAsyncCallback, done_user_data: *mut c_void,
) -> MiaoFfiResult {
    import_ops::import_paths_async_impl(handle, request_id, db_path, request_json, event_cb, event_user_data, done_cb, done_user_data)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_import_cancel(handle: *const MiaoEngineHandle, task_id: *const c_char) -> MiaoFfiResult {
    import_ops::cancel_import_impl(handle, task_id)
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_import_clipboard_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, png_ptr: *const u8,
    png_len: usize, file_name: *const c_char, target_folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    clipboard_import::import_clipboard_async_impl(handle, request_id, db_path, png_ptr, png_len, file_name, target_folder_id, callback, user_data)
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_import_video_frame_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, png_ptr: *const u8,
    png_len: usize, file_name: *const c_char, target_folder_id: *const c_char,
    source_asset_id: *const c_char, pts_ms: i64, frame_index: i64,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    clipboard_import::import_video_frame_async_impl(
        handle, request_id, db_path, png_ptr, png_len, file_name, target_folder_id,
        source_asset_id, pts_ms, frame_index, callback, user_data,
    )
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_watcher_start_all_indexed(
    handle: *const MiaoEngineHandle, db_path: *const c_char, debounce_ms: u32,
    event_cb: MiaoFfiEventCallback, event_user_data: *mut c_void,
) -> MiaoFfiResult {
    watcher_ops::watcher_start_all_indexed_impl(handle, db_path, debounce_ms, event_cb, event_user_data)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_watcher_stop_all(handle: *const MiaoEngineHandle) -> MiaoFfiResult {
    watcher_ops::watcher_stop_all_impl(handle)
}
