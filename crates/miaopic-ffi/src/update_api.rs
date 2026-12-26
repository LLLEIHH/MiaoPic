//! GitHub 版本检查与安装包流式下载 C ABI 导出入口。

use std::ffi::{c_char, c_void};

use crate::error::MiaoFfiResult;
use crate::ffi_util::{ffi_try, opt_cstr, req_cstr, req_path};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};
use crate::update_ops;

#[no_mangle]
pub unsafe extern "C" fn miaopic_update_register_progress_listener(
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        update_ops::set_progress_listener(event_cb, event_user_data as usize);
    }));
}

#[no_mangle]
pub extern "C" fn miaopic_update_cancel_download() -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(update_ops::cancel_download))
        .unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_update_check_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    current_version: *const c_char,
    repo: *const c_char,
    source_mode: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let cur = opt_cstr(current_version, "current_version")?.unwrap_or_default();
        let slug = opt_cstr(repo, "repo")?.unwrap_or_default();
        let mode = opt_cstr(source_mode, "source_mode")?.unwrap_or_default();
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            update_ops::check_github_release_sync(&cur, &slug, &mode)
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_update_download_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    download_url: *const c_char,
    source_mode: *const c_char,
    dest_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let url = req_cstr(download_url, "download_url")?;
        let mode = opt_cstr(source_mode, "source_mode")?.unwrap_or_default();
        let dest = req_path(dest_path, "dest_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            update_ops::download_update_sync(&url, &mode, &dest)
        }))
    })
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_update_download_verified_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    download_url: *const c_char,
    source_mode: *const c_char,
    dest_path: *const c_char,
    expected_size: u64,
    expected_sha256: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_try(|| {
        let url = req_cstr(download_url, "download_url")?;
        let mode = opt_cstr(source_mode, "source_mode")?.unwrap_or_default();
        let dest = req_path(dest_path, "dest_path")?;
        let sha256 = opt_cstr(expected_sha256, "expected_sha256")?.unwrap_or_default();
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            update_ops::download_update_verified_sync(&url, &mode, &dest, expected_size, &sha256)
        }))
    })
}
