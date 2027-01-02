//! # MiaoPic FFI (`miaopic-ffi`)
//!
//! 暴露给 Qt 6 薄 C++20 Shell 的稳定 C ABI 边界（`cdylib` + `cbindgen` 自动生成 `miaopic_ffi.h`）。
//! 所有导出函数统一经 [`error::ffi_catch_unwind`] / [`ffi_util::ffi_try`] 兜底，严禁 panic 跨越边界。

#![deny(clippy::all)]
#![allow(clippy::missing_safety_doc)]

pub mod ai_m2_api;
pub mod ai_m2_ops;
pub mod ai_m3_api;
pub mod ai_m3_ops;
pub mod ai_mcp_api;
pub mod ai_mcp_ops;
pub mod anim_api;
pub mod asset_ctx_api;
pub mod asset_ctx_ops;
pub mod board_api;
pub mod board_geo;
pub mod board_ops;
pub mod clipboard_import;
pub mod color_api;
pub mod e1_api;
pub mod e1_ops;
pub mod e2_api;
pub mod e2_ops;
pub mod e3_api;
pub mod e3_ops;
pub mod e4_api;
pub mod e4_ops;
pub mod eagle_import;
pub mod error;
pub mod ffi_util;
pub mod import_ops;
pub mod indexed_api;
pub mod layout;
pub mod library;
pub mod library_api;
pub mod library_dto;
pub mod media;
pub mod media_hdr;
pub mod organize_api;
pub mod organize_ops;
pub mod pack_api;
pub mod ping;
pub mod plugin_api;
pub mod plugin_mgmt_ops;
pub mod plugin_ops;
pub mod plugin_store_ops;
pub mod runtime;
pub mod search_api;
pub mod search_ops;
pub mod studio_api;
pub mod studio_ops;
pub mod sync_api;
pub mod sync_ops;
pub mod thumb;
pub mod tile_api;
pub mod update_api;
pub mod update_ops;
pub mod watcher_ops;
#[cfg(windows)]
pub mod win_alloc;

#[cfg(windows)]
#[global_allocator]
static MIAOPIC_GLOBAL_ALLOC: win_alloc::MiaoWinAllocator = win_alloc::MiaoWinAllocator;

use std::ffi::{c_char, c_void};

pub use anim_api::{
    miaopic_anim_close, miaopic_anim_next_frame, miaopic_anim_open, miaopic_anim_probe,
    miaopic_anim_reset, miaopic_ffi_anim_frame_free, MiaoAnimHandle, MiaoFfiAnimFrameResult,
};
pub use color_api::{
    miaopic_color_build_canvas_lut_3d, miaopic_color_build_grid_lut_strip,
    miaopic_color_import_cmyk_icc, miaopic_color_init_user_dir, miaopic_color_probe_icc_info,
    miaopic_color_set_cmyk_profile, miaopic_ffi_lut3d_result_free, miaopic_ffi_u16_arc_free,
    MiaoFfiLut3DResult,
};
pub use error::{MiaoFfiErrorCode, MiaoFfiResult};
pub use layout::{
    miaopic_layout_compute, miaopic_layout_compute_adaptive, miaopic_layout_compute_grid,
    miaopic_layout_compute_mock, miaopic_layout_destroy, MiaoFfiLayoutConfig, MiaoFfiLayoutView,
    MiaoLayoutHandle,
};
pub use media::{
    miaopic_ffi_bytes_result_free, miaopic_ffi_image_result_free, miaopic_ffi_rgba_arc_free,
    miaopic_ffi_rgba_vec_free, miaopic_media_clear_sample_cache, miaopic_media_encode_hdr_frame,
    miaopic_media_resolve_preview_fast, miaopic_media_sample_source_pixel, miaopic_preview_cancel,
    MiaoFfiBytesResult, MiaoFfiImageResult,
};
pub use tile_api::{
    miaopic_media_clear_tile_cache, miaopic_media_decode_overview, miaopic_media_decode_tile,
    miaopic_media_probe_tile_info,
};
pub use media_hdr::{
    miaopic_ffi_hdr_image_result_free, miaopic_ffi_rgba16f_vec_free,
    miaopic_media_resolve_hdr_preview, miaopic_media_resolve_hdr_preview_cancellable,
    MiaoFfiHdrImageResult,
};
pub use ping::MiaoFfiAsyncCallback;
pub use runtime::{MiaoEngineHandle, MiaoFfiEventCallback};
pub use thumb::{
    miaopic_thumb_cancel, miaopic_thumb_cancel_bg_pregen, miaopic_thumb_cancel_nas_prewarm,
    miaopic_thumb_clear_all, miaopic_thumb_configure, miaopic_thumb_invalidate_color_pipeline,
    miaopic_thumb_prewarm_cached_batch, miaopic_thumb_set_fast_scrolling,
    miaopic_thumb_set_upgrade_callback, miaopic_thumb_shutdown_all, miaopic_thumb_start_bg_pregen,
    miaopic_thumb_start_nas_prewarm, miaopic_thumb_stats, miaopic_thumb_submit_async,
    miaopic_thumb_trim_memory, miaopic_thumb_try_mem_hit, MiaoFfiThumbCallback,
    MiaoFfiThumbRequest,
};
pub use watcher_ops::miaopic_watcher_start_all_indexed_async;

const FFI_VERSION_CSTR: &[u8] = concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes();

#[no_mangle]
pub extern "C" fn miaopic_ffi_version() -> *const c_char {
    FFI_VERSION_CSTR.as_ptr().cast::<c_char>()
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_result_free(result: MiaoFfiResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        error::free_ffi_result(result);
    }));
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_engine_create(
    out_handle: *mut *mut MiaoEngineHandle,
) -> MiaoFfiResult {
    error::ffi_catch_unwind(|| {
        if out_handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "out_handle 不能为空");
        }
        *out_handle = std::ptr::null_mut();
        match MiaoEngineHandle::new() {
            Ok(handle) => {
                *out_handle = handle.register();
                MiaoFfiResult::ok()
            }
            Err(err_res) => err_res,
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_engine_destroy(handle: *mut MiaoEngineHandle) -> MiaoFfiResult {
    error::ffi_catch_unwind(|| {
        MiaoEngineHandle::destroy_raw(handle);
        MiaoFfiResult::ok()
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_engine_ping_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    message: *const c_char,
    wait_ms: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    error::ffi_catch_unwind(|| {
        ping::dispatch_ping_async(handle, request_id, message, wait_ms, callback, user_data)
    })
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "step12_tests.rs"]
mod step12_tests;

#[cfg(test)]
#[path = "step13_tests.rs"]
mod step13_tests;

#[cfg(test)]
#[path = "step14_tests.rs"]
mod step14_tests;

#[cfg(test)]
#[path = "step16_tests.rs"]
mod step16_tests;

#[cfg(test)]
#[path = "step21_tests.rs"]
mod step21_tests;

#[cfg(test)]
#[path = "step22_tests.rs"]
mod step22_tests;

#[cfg(test)]
#[path = "asset_ctx_tests.rs"]
mod asset_ctx_tests;
