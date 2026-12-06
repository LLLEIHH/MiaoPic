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
pub mod indexed_api;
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
pub mod plugin_mgmt_ops;
pub mod plugin_ops;
pub mod runtime;
pub mod search_api;
pub mod search_ops;
pub mod studio_api;
pub mod studio_ops;
pub mod sync_api;
pub mod sync_ops;
pub mod thumb;
pub mod watcher_ops;

use std::ffi::{c_char, c_void};

pub use error::{MiaoFfiErrorCode, MiaoFfiResult};
pub use layout::{MiaoFfiLayoutConfig, MiaoFfiLayoutView, MiaoLayoutHandle};
pub use media::MiaoFfiImageResult;
pub use media_hdr::MiaoFfiHdrImageResult;
pub use ping::MiaoFfiAsyncCallback;
pub use runtime::{MiaoEngineHandle, MiaoFfiEventCallback};
pub use thumb::{MiaoFfiThumbCallback, MiaoFfiThumbRequest};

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

/// 极速直出高清预览图（快格式零 WebP 编解码、慢格式已知哈希零原图读盘、支持中途取消）。
///
/// # Safety
/// `source_path` 与 `cache_root` 必须为非空有效 NUL 结尾 UTF-8 C 字符串；`known_file_hash` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_resolve_preview_fast(
    task_id: u64,
    source_path: *const c_char,
    cache_root: *const c_char,
    known_file_hash: *const c_char,
    requested_max_edge: u32,
) -> MiaoFfiImageResult {
    media::resolve_preview_fast_impl(
        task_id,
        source_path,
        cache_root,
        known_file_hash,
        requested_max_edge,
    )
}

/// 原子取消正在执行的高清预览解码任务（同时覆盖 SDR 极速预览与 HDR 线性预览）。
#[no_mangle]
pub extern "C" fn miaopic_preview_cancel(task_id: u64) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        media::cancel_preview_task(task_id);
    }));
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

/// 释放由 Rust 内存 LRU 零拷贝移交的 `Arc<[u8]>` 像素句柄（供 `QImage` 清理回调使用）。
///
/// # Safety
/// `ctx` 必须来自本动态库 `MiaoFfiImageResult::rgba_arc_ctx`，且仅释放一次。
#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_rgba_arc_free(ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        media::free_rgba_arc_buffer(ctx);
    }));
}

/// 初始化或热更新缩略图引擎配置（性能档/质量档、显示器档位、磁盘配额与可选同步目录；零缓存清空）。
///
/// # Safety
/// `cache_root` 必须为有效 NUL 结尾 UTF-8 字符串；`sync_thumbs_dir` 可为空。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_configure(
    cache_root: *const c_char,
    tier: u8,
    display_tier: u8,
    disk_quota_mb: u64,
    sync_thumbs_dir: *const c_char,
) -> MiaoFfiResult {
    thumb::configure_impl(cache_root, tier, display_tier, disk_quota_mb, sync_thumbs_dir)
}

/// 注册后台懒升级完成通知回调（`event_type = "thumb:upgraded"`），传空指针可安全解绑。
///
/// # Safety
/// `user_data` 须在解绑或 `miaopic_thumb_shutdown_all` 之前保持有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_set_upgrade_callback(
    callback: MiaoFfiEventCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    thumb::set_upgrade_callback_impl(callback, user_data)
}

/// 0ms 同步探测 Rust 内存 LRU；命中时返回零拷贝预乘 Alpha 缓冲，未命中返回 `rgba_ptr = null`。
///
/// # Safety
/// `req` 内字符串字段须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_try_mem_hit(req: MiaoFfiThumbRequest) -> MiaoFfiImageResult {
    thumb::try_mem_hit_impl(req)
}

/// 向 Rust 多级 LIFO 调度器投递异步缩略图任务，返回任务 ID（供 `miaopic_thumb_cancel` 取消）。
///
/// # Safety
/// `req` 内字符串字段须为有效 NUL 结尾 UTF-8；`callback` 与 `user_data` 须在回调完成前有效。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_submit_async(
    req: MiaoFfiThumbRequest,
    callback: MiaoFfiThumbCallback,
    user_data: *mut c_void,
) -> u64 {
    thumb::submit_async_impl(req, callback, user_data)
}

/// 原子取消指定异步缩略图任务（在出队 / 解码前 / 缩放前 3 个检查点生效）。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_cancel(cache_root: *const c_char, task_id: u64) -> bool {
    thumb::cancel_impl(cache_root, task_id)
}

/// 失效单个素材的内存 LRU 与 SQLite `thumb_cache` 记录。
///
/// # Safety
/// `cache_root` 与 `asset_id` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_invalidate_asset(
    cache_root: *const c_char,
    asset_id: *const c_char,
) -> MiaoFfiResult {
    thumb::invalidate_asset_impl(cache_root, asset_id)
}

/// 查询本地 SSD 磁盘缓存、内存 LRU 与调度器统计摘要（JSON）。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_stats(cache_root: *const c_char) -> MiaoFfiResult {
    thumb::stats_impl(cache_root)
}

/// 立即按指定配额（MB）执行磁盘 LRU 淘汰清理。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_evict_now(
    cache_root: *const c_char,
    quota_mb: u64,
) -> MiaoFfiResult {
    thumb::evict_now_impl(cache_root, quota_mb)
}

/// 清空全部本地缩略图缓存（内存 LRU + 磁盘 `thumbs/` + SQLite 表）。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_clear_all(cache_root: *const c_char) -> MiaoFfiResult {
    thumb::clear_all_impl(cache_root)
}

/// 启动受本地 SSD 配额（70%）约束的后台低并发 NAS 共享缩略图预热（零解码 CPU）。
///
/// # Safety
/// `cache_root`、`db_path`、`nas_sync_dir` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_start_nas_prewarm(
    cache_root: *const c_char,
    db_path: *const c_char,
    nas_sync_dir: *const c_char,
) -> MiaoFfiResult {
    thumb::start_nas_prewarm_impl(cache_root, db_path, nas_sync_dir)
}

/// 取消正在运行的后台 NAS 缩略图预热线程（切库或退出前自动调用）。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_cancel_nas_prewarm(
    cache_root: *const c_char,
) -> MiaoFfiResult {
    thumb::cancel_nas_prewarm_impl(cache_root)
}

/// 启动低优先级单线程后台缩略图预生成（导入后默认自动执行，受 85% 磁盘配额约束且遇滚动让行）。
///
/// # Safety
/// `cache_root` 与 `db_path` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_start_bg_pregen(
    cache_root: *const c_char,
    db_path: *const c_char,
    bucket: u32,
) -> MiaoFfiResult {
    thumb::start_bg_pregen_impl(cache_root, db_path, bucket)
}

/// 取消正在运行的后台缩略图预生成线程（切按需模式、切库或退出前自动调用）。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_cancel_bg_pregen(
    cache_root: *const c_char,
) -> MiaoFfiResult {
    thumb::cancel_bg_pregen_impl(cache_root)
}

/// 通知缩略图引擎画廊是否处于高速滚动状态（后台预生成自动暂停让行）。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_set_fast_scrolling(
    cache_root: *const c_char,
    fast_scrolling: bool,
) -> MiaoFfiResult {
    thumb::set_fast_scrolling_impl(cache_root, fast_scrolling)
}

/// 启动首屏零额外内存预热：仅将本机 SSD 已有 WebP 缓存并发解码进既有内存 LRU（最多 24 张，不读原图）。
///
/// # Safety
/// `cache_root` 与 `request_json` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_prewarm_cached_batch(
    cache_root: *const c_char,
    request_json: *const c_char,
) -> MiaoFfiResult {
    thumb::prewarm_cached_batch_impl(cache_root, request_json)
}

/// 主动收缩指定缓存目录的 Rust 内存 LRU 至 `target_bytes` 以下（供关闭预览/闲置/最小化时回收常驻内存）。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_trim_memory(
    cache_root: *const c_char,
    target_bytes: usize,
) -> MiaoFfiResult {
    thumb::trim_memory_impl(cache_root, target_bytes)
}

/// 释放并关闭指定缓存根目录的缩略图引擎（切换素材库时调用，防止旧库内存 LRU 与工作池常驻泄漏）。
///
/// # Safety
/// `cache_root` 须为有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_thumb_release(cache_root: *const c_char) -> MiaoFfiResult {
    thumb::release_engine_impl(cache_root)
}

/// 优雅关闭全部缩略图引擎工作线程（应用退出前必调）。
#[no_mangle]
pub extern "C" fn miaopic_thumb_shutdown_all() -> MiaoFfiResult {
    thumb::shutdown_all_impl()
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

/// 可中断版本的 HDR 线性 `RGBA16F` 预览解码（配合 `miaopic_preview_cancel(task_id)` 随时中止）。
///
/// # Safety
/// `source_path` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_resolve_hdr_preview_cancellable(
    task_id: u64,
    source_path: *const c_char,
    requested_max_edge: u32,
    raw_linear_develop: bool,
) -> MiaoFfiHdrImageResult {
    media_hdr::resolve_hdr_preview_cancellable_impl(
        task_id,
        source_path,
        requested_max_edge,
        raw_linear_develop,
    )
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
