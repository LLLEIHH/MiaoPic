//! # MiaoPic FFI (`miaopic-ffi`)
//!
//! 暴露给 Qt 6 薄 C++20 Shell 的稳定 C ABI 边界（`cdylib` + `cbindgen` 自动生成 `miaopic_ffi.h`）。
//! 所有导出函数统一经 [`error::ffi_catch_unwind`] 兜底，严禁 panic 跨越边界。

#![deny(clippy::all)]

pub mod asset_ctx_api;
pub mod asset_ctx_ops;
pub mod board_api;
pub mod board_geo;
pub mod board_ops;
pub mod clipboard_import;
pub mod eagle_import;
pub mod error;
pub mod import_ops;
pub mod layout;
pub mod library;
pub mod library_api;
pub mod library_dto;
pub mod media;
pub mod media_hdr;
pub mod organize_api;
pub mod organize_ops;
pub mod ping;
pub mod plugin_api;
pub mod plugin_ops;
pub mod runtime;
pub mod search_api;
pub mod search_ops;
pub mod studio_api;
pub mod studio_ops;
pub mod sync_api;
pub mod sync_ops;
pub mod text;
pub mod watcher_ops;

use std::ffi::{c_char, c_void};

pub use error::{MiaoFfiErrorCode, MiaoFfiResult};
pub use layout::{MiaoFfiLayoutConfig, MiaoFfiLayoutView, MiaoLayoutHandle};
pub use media::MiaoFfiImageResult;
pub use media_hdr::MiaoFfiHdrImageResult;
pub use ping::MiaoFfiAsyncCallback;
pub use runtime::{MiaoEngineHandle, MiaoFfiEventCallback};
pub use text::{
    MiaoFfiAtlasDirtyRect, MiaoFfiAtlasUploadCallback, MiaoFfiGlyphVertex,
    MiaoFfiTextLayoutRequest, MiaoFfiTextLayoutResult, MiaoTextEngineHandle,
};

/// FFI 静态版本字符串（以 NUL 结尾，调用方无需释放）。
const FFI_VERSION_CSTR: &[u8] = concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes();

/// 返回 `miaopic-ffi` 版本字符串指针（静态生命周期，无需释放）。
#[no_mangle]
pub extern "C" fn miaopic_ffi_version() -> *const c_char {
    FFI_VERSION_CSTR.as_ptr().cast::<c_char>()
}

/// 释放 `MiaoFfiResult` 持有的堆分配字符串。
///
/// # Safety
/// `result` 必须由本动态库返回，且每个实例仅能释放一次。
#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_result_free(result: MiaoFfiResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        error::free_ffi_result(result);
    }));
}

/// 初始化引擎句柄（包含内部 Tokio 多线程运行时）。
///
/// # Safety
/// `out_handle` 必须为非空可写指针。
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
                *out_handle = Box::into_raw(Box::new(handle));
                MiaoFfiResult::ok()
            }
            Err(err_res) => err_res,
        }
    })
}

/// 优雅关闭并销毁引擎句柄。允许传入空指针（安全空操作）。
///
/// # Safety
/// `handle` 必须为空指针或由 [`miaopic_engine_create`] 返回且尚未销毁的指针。
#[no_mangle]
pub unsafe extern "C" fn miaopic_engine_destroy(handle: *mut MiaoEngineHandle) -> MiaoFfiResult {
    error::ffi_catch_unwind(|| {
        if handle.is_null() {
            return MiaoFfiResult::ok();
        }
        let mut boxed = Box::from_raw(handle);
        boxed.shutdown();
        drop(boxed);
        MiaoFfiResult::ok()
    })
}

/// 触发异步引擎心跳，完成后在后台线程调用 `callback(request_id, result, user_data)`。
///
/// # Safety
/// `handle` 须有效；`message` 可空或合法 UTF-8 C 字符串；`user_data` 须在引擎销毁前存活。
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

/// 初始化全局 ImageMagick Tier 2 Sidecar，并在 `payload_json` 中返回状态摘要。
///
/// # Safety
/// `user_path` 与 `plugin_dir` 可为空，非空时须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_init_tier2(
    user_path: *const c_char,
    plugin_dir: *const c_char,
    max_concurrency: u32,
) -> MiaoFfiResult {
    media::init_tier2_impl(user_path, plugin_dir, max_concurrency)
}

/// 解析/生成缩略图并直接返回 RGBA8 像素缓冲（复用 `miaopic-core::media::Router`）。
///
/// # Safety
/// `source_path` 与 `cache_root` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_resolve_thumb(
    source_path: *const c_char,
    cache_root: *const c_char,
    requested_max_edge: u32,
) -> MiaoFfiImageResult {
    media::resolve_media_impl(
        source_path,
        cache_root,
        requested_max_edge,
        media::ResolveKind::Thumb,
    )
}

/// 解析/生成高清预览图并直接返回 RGBA8 像素缓冲（复用 `miaopic-core::media::Router`）。
///
/// # Safety
/// `source_path` 与 `cache_root` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_resolve_preview(
    source_path: *const c_char,
    cache_root: *const c_char,
    requested_max_edge: u32,
) -> MiaoFfiImageResult {
    media::resolve_media_impl(
        source_path,
        cache_root,
        requested_max_edge,
        media::ResolveKind::Preview,
    )
}

/// 释放由 `MiaoFfiImageResult` 拆出的 RGBA8 像素缓冲（供 `QImage` 零拷贝清理回调使用）。
///
/// # Safety
/// `ptr` 与 `len` 必须来自本动态库，且仅释放一次。
#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_rgba_free(ptr: *mut u8, len: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        media::free_rgba_buffer(ptr, len);
    }));
}

/// 释放 `MiaoFfiImageResult` 持有的元数据字符串及尚未移交的 RGBA8 像素缓冲。
///
/// # Safety
/// `result` 必须来自本动态库，且仅释放一次。
#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_image_result_free(result: MiaoFfiImageResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        media::free_image_result(result);
    }));
}

/// 实时解码 HDR 图像为线性 scRGB `RGBA16F` 供 Qt 6 RHI GPU 纹理渲染。
///
/// # Safety
/// `source_path` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_resolve_hdr_preview(
    source_path: *const c_char,
    requested_max_edge: u32,
    raw_linear_develop: bool,
) -> MiaoFfiHdrImageResult {
    media_hdr::resolve_hdr_preview_impl(source_path, requested_max_edge, raw_linear_develop)
}

/// 释放由 `MiaoFfiHdrImageResult` 拆出的 `RGBA16F` 像素缓冲。
///
/// # Safety
/// `ptr` 与 `len` 必须来自本动态库，且仅释放一次。
#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_rgba16f_free(ptr: *mut u16, len: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        media_hdr::free_rgba16f_buffer(ptr, len);
    }));
}

/// 释放 `MiaoFfiHdrImageResult` 持有的元数据字符串及尚未移交的 `RGBA16F` 缓冲。
///
/// # Safety
/// `result` 必须来自本动态库，且仅释放一次。
#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_hdr_image_result_free(result: MiaoFfiHdrImageResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        media_hdr::free_hdr_image_result(result);
    }));
}

/// 基于宽高比数组计算确定性瀑布流坐标，零拷贝返回 20B/项缓冲区视图。
///
/// # Safety
/// 当 `count > 0` 时，`aspect_ratios` 必须指向至少 `count` 个 `f64` 的有效内存。
#[no_mangle]
pub unsafe extern "C" fn miaopic_layout_compute(
    config: MiaoFfiLayoutConfig,
    aspect_ratios: *const f64,
    count: usize,
) -> MiaoFfiLayoutView {
    layout::compute_layout_impl(config, aspect_ratios, count)
}

/// 生成确定性 PoC 模拟数据并计算瀑布流坐标（Step 0.3 压测接口）。
#[no_mangle]
pub extern "C" fn miaopic_layout_compute_mock(
    config: MiaoFfiLayoutConfig,
    count: u32,
    seed: u64,
) -> MiaoFfiLayoutView {
    layout::compute_mock_layout_impl(config, count, seed)
}

/// 计算确定性等宽等高网格坐标（1:1 方形图区 + 固定底栏），零拷贝返回 20B/项缓冲区视图。
#[no_mangle]
pub extern "C" fn miaopic_layout_compute_grid(
    config: MiaoFfiLayoutConfig,
    count: u32,
) -> MiaoFfiLayoutView {
    layout::compute_grid_layout_impl(config, count)
}

/// 计算确定性自适应行排坐标（保原图比例铺满画布宽度），零拷贝返回 20B/项缓冲区视图。
///
/// # Safety
/// 当 `count > 0` 时，`aspect_ratios` 必须指向至少包含 `count` 个 `f64` 的有效内存。
#[no_mangle]
pub unsafe extern "C" fn miaopic_layout_compute_adaptive(
    config: MiaoFfiLayoutConfig,
    aspect_ratios: *const f64,
    count: usize,
) -> MiaoFfiLayoutView {
    layout::compute_adaptive_layout_impl(config, aspect_ratios, count)
}

/// 销毁 [`MiaoLayoutHandle`] 并释放内部 20B/项紧凑坐标数组。允许传入空指针。
///
/// # Safety
/// `handle` 必须为空指针或由 `miaopic_layout_compute*` 返回且尚未销毁的指针。
#[no_mangle]
pub unsafe extern "C" fn miaopic_layout_destroy(handle: *mut MiaoLayoutHandle) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        layout::destroy_layout_impl(handle);
    }));
}

/// 初始化双可变字体渲染引擎句柄（Step 1.1b）。
///
/// # Safety
/// `fonts_dir` 可为空（自动回退系统字体）；`out_handle` 须为非空可写指针。
#[no_mangle]
pub unsafe extern "C" fn miaopic_text_engine_create(
    fonts_dir: *const c_char,
    initial_dpr: f32,
    out_handle: *mut *mut MiaoTextEngineHandle,
) -> MiaoFfiResult {
    text::create_text_engine_impl(fonts_dir, initial_dpr, out_handle)
}

/// 销毁文本渲染引擎句柄并释放 R8 图集与字体映射。允许传入空指针。
///
/// # Safety
/// `handle` 须为空指针或尚未销毁的有效句柄。
#[no_mangle]
pub unsafe extern "C" fn miaopic_text_engine_destroy(
    handle: *mut MiaoTextEngineHandle,
) -> MiaoFfiResult {
    text::destroy_text_engine_impl(handle)
}

/// 查询当前已加载的双 VF 字体族名与图集状态摘要（JSON 载荷）。
///
/// # Safety
/// `handle` 须为有效文本引擎句柄。
#[no_mangle]
pub unsafe extern "C" fn miaopic_text_engine_info(
    handle: *const MiaoTextEngineHandle,
) -> MiaoFfiResult {
    text::text_engine_info_impl(handle)
}

/// 执行中英混排布局、光栅化进 R8 图集并返回零拷贝顶点流。
///
/// # Safety
/// `handle` 须有效；`req.text` 可为空或合法 NUL 结尾 UTF-8 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_text_layout(
    handle: *const MiaoTextEngineHandle,
    req: MiaoFfiTextLayoutRequest,
) -> MiaoFfiTextLayoutResult {
    text::layout_text_impl(handle, req)
}

/// 释放 `MiaoFfiTextLayoutResult` 持有的顶点数组。
///
/// # Safety
/// `result` 须由 [`miaopic_text_layout`] 返回且仅释放一次。
#[no_mangle]
pub unsafe extern "C" fn miaopic_text_layout_free(result: MiaoFfiTextLayoutResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        text::free_text_layout_impl(result);
    }));
}

/// 在持锁状态下同步回调交付 R8 图集脏矩形数据供 GPU 增量上传，随后清空脏队列。
///
/// # Safety
/// `handle` 与 `callback` 须非空；回调不得保存 `pixels_ptr` 或 `dirty_rects_ptr` 超出回调作用域。
#[no_mangle]
pub unsafe extern "C" fn miaopic_text_consume_atlas_updates(
    handle: *const MiaoTextEngineHandle,
    force_full_upload: bool,
    callback: MiaoFfiAtlasUploadCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    text::consume_atlas_updates_impl(handle, force_full_upload, callback, user_data)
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
