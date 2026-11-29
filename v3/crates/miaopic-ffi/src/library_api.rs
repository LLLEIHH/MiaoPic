//! Step 1.2 C ABI 导出入口与异步阻塞池派发封装（素材库生命周期 / 导入 / 监听 / 离线卷）。

use std::ffi::{c_char, c_void};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use crate::clipboard_import;
use crate::eagle_import;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::import_ops;
use crate::library::{
    checkpoint_library_sync, close_library_sync, library_snapshot_sync, open_library_sync,
    opt_cstr, refresh_offline_sync, relocate_root_sync, req_cstr,
};
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};
use crate::watcher_ops;

struct SendPtr(*mut c_void);
unsafe impl Send for SendPtr {}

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
    if handle.is_null() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
    }
    let Some(cb) = callback else {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "callback 不能为空");
    };
    let engine = &*handle;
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

/// 异步打开素材库（检查 `.miaopic-lock`，冲突返回 `DbLocked` 并在 `payload_json` 携带持有者信息）。
///
/// # Safety
/// `handle` 与 `db_path` 须有效；`user_data` 须在引擎销毁前存活。
#[no_mangle]
pub unsafe extern "C" fn miaopic_library_open_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    read_only: bool,
    force_takeover: bool,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let path = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            open_library_sync(&path, read_only, force_takeover)
        })
    })
}

/// 同步关闭素材库（用于应用退出收尾）：取消在途导入 → 停止全部目录监听 → `wal_checkpoint(TRUNCATE)` → 释放锁。
///
/// # Safety
/// `handle` 与 `db_path` 均可为空；非空时须指向有效对象或 UTF-8 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_library_close(
    handle: *const MiaoEngineHandle,
    db_path: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let path = match opt_cstr(db_path, "db_path") {
            Ok(p) => p.map(PathBuf::from),
            Err(e) => return e,
        };
        let eng = if handle.is_null() { None } else { Some(&*handle) };
        close_library_sync(eng, path.as_deref())
    })
}

/// 异步执行 `PRAGMA wal_checkpoint(TRUNCATE)`（空闲 60s 定时调用，只读模式自动跳过）。
///
/// # Safety
/// `handle` 与 `db_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_library_checkpoint_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let path = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            checkpoint_library_sync(&path)
        })
    })
}

/// 异步拉取素材库快照（库信息、根目录、文件夹树、全局计数、当前筛选卡片）。
///
/// # Safety
/// `handle` 与 `db_path` 须有效；`query_json` 可为空或合法 JSON。
#[no_mangle]
pub unsafe extern "C" fn miaopic_library_snapshot_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    query_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let path = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let q = match opt_cstr(query_json, "query_json") {
            Ok(v) => v.unwrap_or_default(),
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            library_snapshot_sync(&path, &q)
        })
    })
}

/// 异步探测所有根目录可达性并更新离线标记（绝不删除元数据）。
///
/// # Safety
/// `handle` 与 `db_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_roots_refresh_offline_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let path = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            refresh_offline_sync(&path)
        })
    })
}

/// 异步一键重定位根目录（Relocate Root）并立即复检可达性。
///
/// # Safety
/// `handle`、`db_path`、`root_id`、`new_root_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_roots_relocate_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    root_id: *const c_char,
    new_root_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let path = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let rid = match req_cstr(root_id, "root_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let new_root = match req_cstr(new_root_path, "new_root_path") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            relocate_root_sync(&path, &rid, &new_root)
        })
    })
}

/// 异步导入 Eagle 库（索引模式），同步返回 `{ taskId }`，100ms 节流推送 `import:progress`。
///
/// # Safety
/// `handle`、`db_path`、`eagle_dir` 须有效；`display_name` 可为空。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_import_eagle_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    eagle_dir: *const c_char,
    display_name: *const c_char,
    include_deleted: bool,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
    done_cb: MiaoFfiAsyncCallback,
    done_user_data: *mut c_void,
) -> MiaoFfiResult {
    eagle_import::import_eagle_async_impl(
        handle,
        request_id,
        db_path,
        eagle_dir,
        display_name,
        include_deleted,
        event_cb,
        event_user_data,
        done_cb,
        done_user_data,
    )
}

/// 异步通用文件/文件夹批量导入（托管/索引双模式），同步返回 `{ taskId }`，100ms 节流推送 `import:progress`。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_import_paths_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
    done_cb: MiaoFfiAsyncCallback,
    done_user_data: *mut c_void,
) -> MiaoFfiResult {
    import_ops::import_paths_async_impl(
        handle,
        request_id,
        db_path,
        request_json,
        event_cb,
        event_user_data,
        done_cb,
        done_user_data,
    )
}

/// 取消指定导入任务（`AtomicBool` 置位，已提交批次保留不回滚）。
///
/// # Safety
/// `handle` 与 `task_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_import_cancel(
    handle: *const MiaoEngineHandle,
    task_id: *const c_char,
) -> MiaoFfiResult {
    import_ops::cancel_import_impl(handle, task_id)
}

/// 异步导入剪贴板 PNG 位图到托管库。
///
/// # Safety
/// `handle`、`db_path` 须有效；`png_ptr` 指向至少 `png_len` 字节有效内存。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_import_clipboard_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    png_ptr: *const u8,
    png_len: usize,
    file_name: *const c_char,
    target_folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    clipboard_import::import_clipboard_async_impl(
        handle,
        request_id,
        db_path,
        png_ptr,
        png_len,
        file_name,
        target_folder_id,
        callback,
        user_data,
    )
}

/// 为指定索引根目录启动目录监听（多槽）。
///
/// # Safety
/// `handle`、`db_path`、`root_id`、`root_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_watcher_start(
    handle: *const MiaoEngineHandle,
    db_path: *const c_char,
    root_id: *const c_char,
    root_path: *const c_char,
    debounce_ms: u32,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) -> MiaoFfiResult {
    watcher_ops::watcher_start_impl(
        handle,
        db_path,
        root_id,
        root_path,
        debounce_ms,
        event_cb,
        event_user_data,
    )
}

/// 为库内全部在线 `indexed` 根目录启动多槽目录监听。
///
/// # Safety
/// `handle` 与 `db_path` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_watcher_start_all_indexed(
    handle: *const MiaoEngineHandle,
    db_path: *const c_char,
    debounce_ms: u32,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) -> MiaoFfiResult {
    watcher_ops::watcher_start_all_indexed_impl(
        handle,
        db_path,
        debounce_ms,
        event_cb,
        event_user_data,
    )
}

/// 停止指定 `root_id` 的目录监听（幂等）。
///
/// # Safety
/// `handle` 与 `root_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_watcher_stop(
    handle: *const MiaoEngineHandle,
    root_id: *const c_char,
) -> MiaoFfiResult {
    watcher_ops::watcher_stop_impl(handle, root_id)
}

/// 停止全部活跃目录监听器并等待线程退出。
///
/// # Safety
/// `handle` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_watcher_stop_all(
    handle: *const MiaoEngineHandle,
) -> MiaoFfiResult {
    watcher_ops::watcher_stop_all_impl(handle)
}

/// 查询当前全部活跃监听器槽位。
///
/// # Safety
/// `handle` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_watcher_status(
    handle: *const MiaoEngineHandle,
) -> MiaoFfiResult {
    watcher_ops::watcher_status_impl(handle)
}
