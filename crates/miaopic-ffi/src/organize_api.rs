//! Step 1.3 C ABI 异步导出入口（详情、元信息修改、一图多分组、回收站、文件夹与标签 CRUD）。

use std::ffi::{c_char, c_void};
use std::path::PathBuf;

use crate::error::{ffi_catch_unwind, MiaoFfiResult};
use crate::library::{opt_cstr, req_cstr};
use crate::library_api::dispatch_blocking_async;
use crate::organize_ops::*;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

/// 异步读取单条素材完整详情（主色调、所属文件夹、标签、文件大小与时间戳）。
///
/// # Safety
/// `handle`、`db_path`、`asset_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_asset_detail_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    asset_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let aid = match req_cstr(asset_id, "asset_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            asset_detail_sync(&db, &aid)
        })
    })
}

/// 异步批量更新素材元信息（星标 / 备注 + FTS5 / 标签大小写不敏感复用与移除）。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_asset_update_meta_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            update_meta_sync(&db, &req)
        })
    })
}

/// 异步批量修改素材文件夹归属（`add` 一图多分组 / `replace` / `remove`）。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_assign_folders_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            assign_folders_sync(&db, &req)
        })
    })
}

/// 异步批量软删除 / 恢复 / 仅移出索引 / 永久删除素材。
///
/// # Safety
/// `handle`、`db_path`、`request_json` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_remove_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            remove_assets_sync(&db, &req)
        })
    })
}

/// 异步新建文件夹（`parent_id` 可为空表示根层）。
///
/// # Safety
/// `handle`、`db_path`、`name` 须有效；`parent_id` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_create_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    parent_id: *const c_char,
    name: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let parent = match opt_cstr(parent_id, "parent_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let fname = match req_cstr(name, "name") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_create_sync(&db, parent.as_deref(), &fname)
        })
    })
}

/// 异步重命名文件夹。
///
/// # Safety
/// `handle`、`db_path`、`folder_id`、`new_name` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_rename_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    new_name: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let nname = match req_cstr(new_name, "new_name") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_rename_sync(&db, &fid, &nname)
        })
    })
}

/// 异步设置或清除文件夹图标颜色（`color` 为空指针或空串表示恢复默认颜色）。
///
/// # Safety
/// `handle`、`db_path`、`folder_id` 须有效；`color` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_set_color_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    color: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let col = match opt_cstr(color, "color") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_set_color_sync(&db, &fid, col.as_deref())
        })
    })
}

/// 异步移动文件夹到新父节点（`new_parent_id` 可为空表示移至根层）。
///
/// # Safety
/// `handle`、`db_path`、`folder_id` 须有效；`new_parent_id` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_move_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    new_parent_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let np = match opt_cstr(new_parent_id, "new_parent_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_move_sync(&db, &fid, np.as_deref())
        })
    })
}

/// 异步删除文件夹（仅解绑素材关联，绝不删除素材本身）。
///
/// # Safety
/// `handle`、`db_path`、`folder_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_delete_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_delete_sync(&db, &fid)
        })
    })
}

/// 异步预检「解散文件夹」的影响范围（只读，供二次确认弹窗展示）。
///
/// # Safety
/// `handle`、`db_path`、`folder_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_dissolve_plan_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_dissolve_plan_sync(&db, &fid)
        })
    })
}

/// 异步将指定文件夹及其所有子文件夹按层级顺序导出到目标磁盘目录。
///
/// # Safety
/// `handle`、`db_path`、`folder_id`、`target_dir` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_export_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    target_dir: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let tdir = match req_cstr(target_dir, "target_dir") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_export_sync(&db, &fid, &tdir)
        })
    })
}

/// 异步解散文件夹（子文件夹与素材上移至上一级文件夹，根目录解散时孤立素材进入未分类）。
///
/// # Safety
/// `handle`、`db_path`、`folder_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_dissolve_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_dissolve_sync(&db, &fid)
        })
    })
}

/// 异步预检「删除文件夹（删除素材）」的影响范围（区分独占素材与多文件夹共享素材）。
///
/// # Safety
/// `handle`、`db_path`、`folder_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_delete_plan_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_delete_plan_sync(&db, &fid)
        })
    })
}

/// 异步执行「删除文件夹（删除素材）」：删除独占素材索引记录并删除文件夹，共享素材在其他文件夹保留不动。
///
/// # Safety
/// `handle`、`db_path`、`folder_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_delete_with_assets_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let fid = match req_cstr(folder_id, "folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_delete_with_assets_sync(&db, &fid)
        })
    })
}

/// 异步重命名标签（同名冲突返回 `InvalidArgs`，自动同步受影响素材 FTS5）。
///
/// # Safety
/// `handle`、`db_path`、`tag_id`、`new_name` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_tag_rename_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    tag_id: *const c_char,
    new_name: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let tid = match req_cstr(tag_id, "tag_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let nname = match req_cstr(new_name, "new_name") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            tag_rename_sync(&db, &tid, &nname)
        })
    })
}

/// 异步删除标签（仅解绑关联、同步 FTS5，绝不删除素材本身）。
///
/// # Safety
/// `handle`、`db_path`、`tag_id` 须有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_tag_delete_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    tag_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let db = match req_cstr(db_path, "db_path") {
            Ok(p) => PathBuf::from(p),
            Err(e) => return e,
        };
        let tid = match req_cstr(tag_id, "tag_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            tag_delete_sync(&db, &tid)
        })
    })
}
