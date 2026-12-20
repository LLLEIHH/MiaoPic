//! E2 C ABI 导出入口：本地多模态视觉推理 Sidecar、硬件探测与档位推荐、显存礼仪、本地 OCR 与框选局部搜图。

use std::ffi::{c_char, c_void};

use crate::e2_ops;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, opt_cstr, req_cstr, req_path};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_status_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db_opt = opt_cstr(db_path, "db_path")?.map(std::path::PathBuf::from);
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e2_ops::e2_status_sync(&dir, db_opt.as_deref())
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_save_local_config_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    local_ai_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let raw = req_cstr(local_ai_json, "local_ai_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e2_ops::e2_save_local_config_sync(&dir, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_manage_model_pack_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    payload_json: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let raw = req_cstr(payload_json, "payload_json")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e2_ops::e2_manage_model_pack_sync(&dir, &raw)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_stop_worker_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, || {
            e2_ops::e2_stop_worker_sync()
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_build_visual_index_async(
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
            e2_ops::e2_build_visual_index_sync(&dir, &db, read_only, ids.as_deref())
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_run_local_ocr_async(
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
            e2_ops::e2_run_local_ocr_sync(&dir, &db, read_only, ids.as_deref())
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_crop_visual_search_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    asset_id: *const c_char,
    x_norm: f32,
    y_norm: f32,
    w_norm: f32,
    h_norm: f32,
    omni_query: *const c_char,
    folder_id: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        let aid = req_cstr(asset_id, "asset_id")?;
        let omni = opt_cstr(omni_query, "omni_query")?;
        let fid = opt_cstr(folder_id, "folder_id")?;
        let cap = if limit == 0 { 24 } else { limit.clamp(1, 100) as usize };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e2_ops::e2_crop_visual_search_sync(
                &dir,
                &db,
                &aid,
                x_norm,
                y_norm,
                w_norm,
                h_norm,
                omni.as_deref(),
                fid.as_deref(),
                cap,
            )
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_image_path_search_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    image_path: *const c_char,
    omni_query: *const c_char,
    folder_id: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        let img_path = req_path(image_path, "image_path")?;
        let omni = opt_cstr(omni_query, "omni_query")?;
        let fid = opt_cstr(folder_id, "folder_id")?;
        let cap = if limit == 0 { 60 } else { limit.clamp(1, 200) as usize };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e2_ops::e2_image_path_search_sync(
                &dir,
                &db,
                &img_path,
                omni.as_deref(),
                fid.as_deref(),
                cap,
            )
        }))
    })
}

const MAX_IMAGE_SEARCH_BYTES: usize = 64 * 1024 * 1024;

#[no_mangle]
pub unsafe extern "C" fn miaopic_e2_image_bytes_search_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    config_dir: *const c_char,
    db_path: *const c_char,
    image_ptr: *const u8,
    image_len: usize,
    source_label: *const c_char,
    omni_query: *const c_char,
    folder_id: *const c_char,
    limit: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(config_dir, "config_dir")?;
        let db = req_path(db_path, "db_path")?;
        if image_ptr.is_null() || image_len == 0 || image_len > MAX_IMAGE_SEARCH_BYTES {
            return Err(MiaoFfiResult::err(
                crate::error::MiaoFfiErrorCode::InvalidArgs,
                "以图搜图图片字节无效或超过 64MB 限制",
            ));
        }
        let bytes = std::slice::from_raw_parts(image_ptr, image_len).to_vec();
        let label = opt_cstr(source_label, "source_label")?.unwrap_or_else(|| "剪贴板图片".into());
        let omni = opt_cstr(omni_query, "omni_query")?;
        let fid = opt_cstr(folder_id, "folder_id")?;
        let cap = if limit == 0 { 60 } else { limit.clamp(1, 200) as usize };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            e2_ops::e2_image_bytes_search_sync(
                &dir,
                &db,
                &bytes,
                &label,
                omni.as_deref(),
                fid.as_deref(),
                cap,
            )
        }))
    })
}

/// 供轻量化 `miaopic-ai-worker.exe` 启动器动态加载执行的本地推理 Sidecar 入口
/// （复用 `miaopic_ffi.dll` 内核，避免安装包重复静态链接整套 `miaopic-core`）。
/// cbindgen:ignore
#[no_mangle]
pub extern "C" fn miaopic_ai_worker_run_cli() -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        miaopic_ai_worker::worker_cli::run_from_env,
    ))
    .unwrap_or(1)
}
