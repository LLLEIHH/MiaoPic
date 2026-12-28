//! Step 1.3 C ABI 异步导出入口（详情、元信息修改、一图多分组、回收站、文件夹与标签 CRUD）。

use std::ffi::{c_char, c_void};

use crate::error::MiaoFfiResult;
use crate::ffi_util::{
    dispatch_db_2str, dispatch_db_str, ffi_try, opt_cstr, req_cstr, req_path,
};
use crate::library_api::dispatch_blocking_async;
use crate::organize_ops::*;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[no_mangle]
pub unsafe extern "C" fn miaopic_asset_detail_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, asset_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, asset_id, "asset_id", callback, user_data, asset_detail_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_asset_update_meta_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, update_meta_sync)
}

/// 同步更新素材元信息（专供窗口关闭/退出阶段对尚未落盘的检查器备注做零丢失刷盘）。
#[no_mangle]
pub unsafe extern "C" fn miaopic_asset_update_meta_sync(
    db_path: *const c_char,
    request_json: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let req = req_cstr(request_json, "request_json")?;
        Ok(update_meta_sync(&db, &req))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_assign_folders_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, assign_folders_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_assets_remove_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, request_json: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, request_json, "request_json", callback, user_data, remove_assets_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_create_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, parent_id: *const c_char,
    name: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, parent, fname) = (req_path(db_path, "db_path")?, opt_cstr(parent_id, "parent_id")?, req_cstr(name, "name")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || folder_create_sync(&db, parent.as_deref(), &fname)))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_create_at_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, parent_id: *const c_char,
    name: *const c_char, after_folder_id: *const c_char, prepend: i32,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, parent, fname, after) = (
            req_path(db_path, "db_path")?,
            opt_cstr(parent_id, "parent_id")?,
            req_cstr(name, "name")?,
            opt_cstr(after_folder_id, "after_folder_id")?,
        );
        let is_prepend = prepend != 0;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            folder_create_at_sync(&db, parent.as_deref(), &fname, after.as_deref(), is_prepend)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_rename_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    new_name: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, folder_id, "folder_id", new_name, "new_name", callback, user_data, folder_rename_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_move_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    new_parent_id: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, fid, parent) = (req_path(db_path, "db_path")?, req_cstr(folder_id, "folder_id")?, opt_cstr(new_parent_id, "new_parent_id")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || folder_move_sync(&db, &fid, parent.as_deref())))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_reorder_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    before_folder_id: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, fid, before) = (req_path(db_path, "db_path")?, req_cstr(folder_id, "folder_id")?, opt_cstr(before_folder_id, "before_folder_id")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || folder_reorder_sync(&db, &fid, before.as_deref())))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_set_color_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    color: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, fid, col) = (req_path(db_path, "db_path")?, req_cstr(folder_id, "folder_id")?, opt_cstr(color, "color")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || folder_set_color_sync(&db, &fid, col.as_deref())))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_delete_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, folder_id, "folder_id", callback, user_data, folder_delete_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_dissolve_plan_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, folder_id, "folder_id", callback, user_data, folder_dissolve_plan_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_export_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    target_dir: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let (db, fid, tdir) = (req_path(db_path, "db_path")?, req_cstr(folder_id, "folder_id")?, req_path(target_dir, "target_dir")?);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || folder_export_sync(&db, &fid, &tdir)))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_dissolve_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, folder_id, "folder_id", callback, user_data, folder_dissolve_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_delete_plan_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, folder_id, "folder_id", callback, user_data, folder_delete_plan_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_folder_delete_with_assets_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, folder_id, "folder_id", callback, user_data, folder_delete_with_assets_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_tag_rename_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, tag_id: *const c_char,
    new_name: *const c_char, callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_2str(handle, request_id, db_path, tag_id, "tag_id", new_name, "new_name", callback, user_data, tag_rename_sync)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_tag_delete_async(
    handle: *const MiaoEngineHandle, request_id: u64, db_path: *const c_char, tag_id: *const c_char,
    callback: MiaoFfiAsyncCallback, user_data: *mut c_void,
) -> MiaoFfiResult {
    dispatch_db_str(handle, request_id, db_path, tag_id, "tag_id", callback, user_data, tag_delete_sync)
}
