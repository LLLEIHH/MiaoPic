//! 媒体缩略图 / 高清预览图 FFI 桥接（Step 0.2）。
//!
//! 复用 `miaopic-core::media::Router`（Tier 1 原生 + ImageMagick Tier 2 兜底 + BLAKE3 WebP 磁盘缓存），
//! 直接向 C++ `QQuickAsyncImageProvider` 返回 RGBA8 像素缓冲，实现零 Base64 / 零 HTTP 协议栈出图。

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_void, CStr};
use std::path::{Component, Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use miaopic_core::error::MiaoError;
use miaopic_core::media::magick;
use miaopic_core::media::preview::PreviewDirectOutcome;
use miaopic_core::media::resize;
use miaopic_core::media::{DecodedImage, Router};
use serde::Serialize;

use crate::error::{
    ffi_catch_unwind, free_ffi_result, into_c_string, MiaoFfiErrorCode, MiaoFfiResult,
};

/// 缩略图 / 预览图解析结果（含零拷贝 RGBA8 像素缓冲与缓存元信息）。
///
/// 内存所有权约定：
/// - C++ 可将 `rgba_ptr` / `rgba_len` 移交给 `QImage` 自定义清理回调（调 `miaopic_ffi_rgba_free`），
///   并将 `rgba_ptr` 置空、`rgba_len` 置 0；
/// - 随后调用 `miaopic_ffi_image_result_free` 释放其余元数据字符串（若 `rgba_ptr` 未置空也会一并释放）。
#[repr(C)]
pub struct MiaoFfiImageResult {
    pub status: MiaoFfiResult,
    pub width: u32,
    pub height: u32,
    pub natural_width: u32,
    pub natural_height: u32,
    pub bit_depth: u8,
    pub from_cache: bool,
    /// `true` 表示 `rgba_ptr` 为预乘 Alpha（对齐 `QImage::Format_RGBA8888_Premultiplied`）
    pub premultiplied: bool,
    /// `true` 表示极端长/宽图已做顶部或居中防糊裁切
    pub is_cropped: bool,
    /// 实际命中的像素桶（384 / 512 / 768 / 1024）
    pub thumb_bucket: u32,
    /// 实际命中的渲染档位（0 = Speed, 1 = Quality）
    pub thumb_tier: u8,
    /// `true` 表示本次返回的是低规格占位图，后台懒升级正在执行
    pub upgrade_pending: bool,
    pub color_mode: *mut c_char,
    pub cache_path: *mut c_char,
    pub source_hash: *mut c_char,
    pub rgba_ptr: *mut u8,
    pub rgba_len: usize,
    /// 若非空，表示 `rgba_ptr` 指向 Rust 内存 LRU 共享的 `Arc<[u8]>`，释放时调用 `miaopic_ffi_rgba_arc_free`
    pub rgba_arc_ctx: *mut c_void,
}

impl MiaoFfiImageResult {
    pub(crate) fn from_error(status: MiaoFfiResult) -> Self {
        Self {
            status,
            width: 0,
            height: 0,
            natural_width: 0,
            natural_height: 0,
            bit_depth: 0,
            from_cache: false,
            premultiplied: false,
            is_cropped: false,
            thumb_bucket: 0,
            thumb_tier: 0,
            upgrade_pending: false,
            color_mode: ptr::null_mut(),
            cache_path: ptr::null_mut(),
            source_hash: ptr::null_mut(),
            rgba_ptr: ptr::null_mut(),
            rgba_len: 0,
            rgba_arc_ctx: ptr::null_mut(),
        }
    }

    pub(crate) fn empty_miss() -> Self {
        Self::from_error(MiaoFfiResult::ok())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MagickStatusPayload {
    available: bool,
    bin_path: Option<String>,
    source: Option<String>,
    config_dir: Option<String>,
    max_concurrency: usize,
}

#[derive(Clone, Copy)]
pub(crate) enum ResolveKind {
    Thumb,
    Preview,
}

/// 释放由 Rust 分配的 RGBA8 像素缓冲。
///
/// # Safety
/// `ptr` 与 `len` 必须来自本动态库 `MiaoFfiImageResult`，且仅释放一次。
pub(crate) unsafe fn free_rgba_buffer(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        let slice_ptr = ptr::slice_from_raw_parts_mut(ptr, len);
        drop(Box::from_raw(slice_ptr));
    }
}

/// 释放由 Rust 内存 LRU 零拷贝共享的 `Arc<[u8]>` 像素句柄。
///
/// # Safety
/// `ctx` 必须来自本动态库 `MiaoFfiImageResult::rgba_arc_ctx`，且仅释放一次。
pub(crate) unsafe fn free_rgba_arc_buffer(ctx: *mut c_void) {
    if !ctx.is_null() {
        drop(Box::from_raw(ctx.cast::<Arc<[u8]>>()));
    }
}

/// 释放 `MiaoFfiImageResult` 内的全部堆分配字段。
///
/// # Safety
/// 所有非空指针必须来源于本动态库，且不得重复释放。
pub(crate) unsafe fn free_image_result(result: MiaoFfiImageResult) {
    free_ffi_result(result.status);
    if !result.color_mode.is_null() {
        drop(std::ffi::CString::from_raw(result.color_mode));
    }
    if !result.cache_path.is_null() {
        drop(std::ffi::CString::from_raw(result.cache_path));
    }
    if !result.source_hash.is_null() {
        drop(std::ffi::CString::from_raw(result.source_hash));
    }
    if !result.rgba_arc_ctx.is_null() {
        free_rgba_arc_buffer(result.rgba_arc_ctx);
    } else {
        free_rgba_buffer(result.rgba_ptr, result.rgba_len);
    }
}

/// 初始化或刷新全局 ImageMagick Tier 2 Sidecar。
///
/// # Safety
/// `user_path` 与 `plugin_dir` 可为空，非空时必须为有效 NUL 结尾 UTF-8 C 字符串。
pub(crate) unsafe fn init_tier2_impl(
    user_path: *const c_char,
    plugin_dir: *const c_char,
    max_concurrency: u32,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let user_pb = match opt_cstr_to_path(user_path, "user_path") {
            Ok(p) => p,
            Err(res) => return res,
        };
        let plugin_pb = match opt_cstr_to_path(plugin_dir, "plugin_dir") {
            Ok(p) => p,
            Err(res) => return res,
        };
        let conc = if max_concurrency == 0 {
            None
        } else {
            Some(max_concurrency as usize)
        };

        let status = match magick::register_global(user_pb.as_deref(), plugin_pb.as_deref(), conc) {
            Ok(s) => s,
            Err(_) => magick::global_status(),
        };

        let payload = MagickStatusPayload {
            available: status.available,
            bin_path: status.bin_path,
            source: status.source,
            config_dir: status.config_dir,
            max_concurrency: status.max_concurrency,
        };
        match serde_json::to_string(&payload) {
            Ok(json) => MiaoFfiResult::ok_json(json),
            Err(e) => MiaoFfiResult::err(
                MiaoFfiErrorCode::Unknown,
                format!("序列化 Tier 2 状态失败: {e}"),
            ),
        }
    })
}

/// 解析缩略图或高清预览图并输出 RGBA8 像素缓冲。
///
/// # Safety
/// `source_path` 与 `cache_root` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
pub(crate) unsafe fn resolve_media_impl(
    source_path: *const c_char,
    cache_root: *const c_char,
    requested_max_edge: u32,
    kind: ResolveKind,
) -> MiaoFfiImageResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let src = match req_cstr_to_path(source_path, "source_path") {
            Ok(p) => p,
            Err(err) => return MiaoFfiImageResult::from_error(err),
        };
        let cache_dir = match req_cstr_to_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(err) => return MiaoFfiImageResult::from_error(err),
        };

        if let Some(offline_err) = check_volume_offline(&src) {
            return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&offline_err));
        }

        let router = Router::new(cache_dir);
        let outcome = match kind {
            ResolveKind::Thumb => router.thumb(&src),
            ResolveKind::Preview => router.preview(&src),
        };

        let outcome = match outcome {
            Ok(o) => o,
            Err(err) => return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err)),
        };

        let webp_bytes = match std::fs::read(&outcome.path) {
            Ok(b) => b,
            Err(e) => {
                let err = MiaoError::from(e);
                return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err));
            }
        };

        let (_, mut decoded) = match Router::decode_bytes(&outcome.path, &webp_bytes) {
            Ok(d) => d,
            Err(err) => return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err)),
        };

        if requested_max_edge > 0
            && (decoded.width > requested_max_edge || decoded.height > requested_max_edge)
        {
            let (tw, th) =
                resize::fit_dimensions(decoded.width, decoded.height, requested_max_edge);
            match resize::resize_to(&decoded, tw, th) {
                Ok(resized) => decoded = resized,
                Err(err) => {
                    return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err))
                }
            }
        }

        pack_decoded_result(decoded, &outcome)
    }));

    match inner {
        Ok(res) => res,
        Err(payload) => {
            let detail = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "Rust 媒体解码发生未知 panic".to_string()
            };
            MiaoFfiImageResult::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::Unknown,
                format!("panic: {detail}"),
            ))
        }
    }
}

struct PreviewCancelState {
    active: HashMap<u64, Arc<AtomicBool>>,
    /// 记录在解码线程进入 `register()` 之前就已经到达的取消请求，防止快速翻页竞态丢失取消信号。
    pre_cancelled: VecDeque<u64>,
}

fn preview_cancel_table() -> &'static Mutex<PreviewCancelState> {
    static TABLE: OnceLock<Mutex<PreviewCancelState>> = OnceLock::new();
    TABLE.get_or_init(|| {
        Mutex::new(PreviewCancelState {
            active: HashMap::new(),
            pre_cancelled: VecDeque::with_capacity(64),
        })
    })
}

/// 预览解码任务取消守卫（进入 Rust 解码时登记 `task_id`，退出/panic 时 RAII 清理，零泄漏）。
pub(crate) struct PreviewCancelGuard {
    task_id: u64,
    flag: Arc<AtomicBool>,
}

impl PreviewCancelGuard {
    pub(crate) fn register(task_id: u64) -> Option<Self> {
        if task_id == 0 {
            return None;
        }
        let mut state = preview_cancel_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let already_cancelled = if let Some(pos) = state.pre_cancelled.iter().position(|&id| id == task_id) {
            state.pre_cancelled.remove(pos);
            true
        } else {
            false
        };
        let flag = Arc::new(AtomicBool::new(already_cancelled));
        state.active.insert(task_id, Arc::clone(&flag));
        Some(Self { task_id, flag })
    }

    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.flag
    }
}

impl Drop for PreviewCancelGuard {
    fn drop(&mut self) {
        let mut state = preview_cancel_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.active.remove(&self.task_id);
    }
}

/// 原子取消指定 `task_id` 的正在执行的高清预览解码（同时覆盖 SDR 极速预览与 HDR 线性预览）。
pub(crate) fn cancel_preview_task(task_id: u64) {
    if task_id == 0 {
        return;
    }
    let mut state = preview_cancel_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(flag) = state.active.get(&task_id) {
        flag.store(true, Ordering::Relaxed);
    } else if !state.pre_cancelled.contains(&task_id) {
        if state.pre_cancelled.len() >= 256 {
            state.pre_cancelled.pop_front();
        }
        state.pre_cancelled.push_back(task_id);
    }
}

/// Lightbox 极速直出高清预览图（快格式零 WebP 编解码、慢格式已知哈希零原图读盘、支持中途取消）。
///
/// # Safety
/// `source_path` 与 `cache_root` 必须为非空有效 NUL 结尾 UTF-8 C 字符串；`known_file_hash` 可为空。
pub(crate) unsafe fn resolve_preview_fast_impl(
    task_id: u64,
    source_path: *const c_char,
    cache_root: *const c_char,
    known_file_hash: *const c_char,
    requested_max_edge: u32,
) -> MiaoFfiImageResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let src = match req_cstr_to_path(source_path, "source_path") {
            Ok(p) => p,
            Err(err) => return MiaoFfiImageResult::from_error(err),
        };
        let cache_dir = match req_cstr_to_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(err) => return MiaoFfiImageResult::from_error(err),
        };
        let known_hash = if known_file_hash.is_null() {
            None
        } else {
            CStr::from_ptr(known_file_hash)
                .to_str()
                .ok()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };

        if let Some(offline_err) = check_volume_offline(&src) {
            return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&offline_err));
        }

        let _cancel_guard = PreviewCancelGuard::register(task_id);
        let cancel_ref = _cancel_guard.as_ref().map(|g| g.flag());

        let router = Router::new(cache_dir);
        let out = match router.decode_preview_direct(
            &src,
            known_hash.as_deref(),
            requested_max_edge,
            cancel_ref,
        ) {
            Ok(v) => v,
            Err(err) => {
                return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err));
            }
        };

        pack_direct_preview_result(out)
    }));

    match inner {
        Ok(res) => res,
        Err(payload) => {
            let detail = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "Rust 高清预览解码发生未知 panic".to_string()
            };
            MiaoFfiImageResult::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::Unknown,
                format!("panic: {detail}"),
            ))
        }
    }
}

fn pack_direct_preview_result(out: PreviewDirectOutcome) -> MiaoFfiImageResult {
    let width = out.decoded.width;
    let height = out.decoded.height;
    let boxed: Box<[u8]> = out.decoded.rgba.into_boxed_slice();
    let rgba_len = boxed.len();
    let rgba_ptr = Box::into_raw(boxed) as *mut u8;

    MiaoFfiImageResult {
        status: MiaoFfiResult::ok(),
        width,
        height,
        natural_width: out.natural_width,
        natural_height: out.natural_height,
        bit_depth: out.bit_depth,
        from_cache: out.from_cache,
        premultiplied: out.premultiplied,
        is_cropped: false,
        thumb_bucket: 0,
        thumb_tier: 1,
        upgrade_pending: false,
        color_mode: into_c_string(&out.color_mode),
        cache_path: into_c_string(&out.cache_path.to_string_lossy()),
        source_hash: into_c_string(&out.source_hash),
        rgba_ptr,
        rgba_len,
        rgba_arc_ctx: ptr::null_mut(),
    }
}

fn pack_decoded_result(
    decoded: DecodedImage,
    outcome: &miaopic_core::ThumbOutcome,
) -> MiaoFfiImageResult {
    let boxed: Box<[u8]> = decoded.rgba.into_boxed_slice();
    let rgba_len = boxed.len();
    let rgba_ptr = Box::into_raw(boxed) as *mut u8;

    MiaoFfiImageResult {
        status: MiaoFfiResult::ok(),
        width: decoded.width,
        height: decoded.height,
        natural_width: outcome.natural_width,
        natural_height: outcome.natural_height,
        bit_depth: outcome.bit_depth,
        from_cache: outcome.from_cache,
        premultiplied: false,
        is_cropped: false,
        thumb_bucket: 0,
        thumb_tier: 0,
        upgrade_pending: false,
        color_mode: into_c_string(&outcome.color_mode),
        cache_path: into_c_string(&outcome.path.to_string_lossy()),
        source_hash: into_c_string(&outcome.source_hash),
        rgba_ptr,
        rgba_len,
        rgba_arc_ctx: ptr::null_mut(),
    }
}

/// 若路径指向不存在的盘符/卷根目录，返回 `ERR_VOLUME_OFFLINE` 而非普通缺失错误。
fn check_volume_offline(path: &Path) -> Option<MiaoError> {
    if path.exists() {
        return None;
    }
    let mut prefix_root = PathBuf::new();
    let mut has_prefix = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                prefix_root.push(p.as_os_str());
                has_prefix = true;
            }
            Component::RootDir => {
                prefix_root.push(comp.as_os_str());
                break;
            }
            _ => break,
        }
    }
    if has_prefix && !prefix_root.exists() {
        return Some(MiaoError::VolumeOffline(format!(
            "磁盘卷不可达：{}",
            prefix_root.display()
        )));
    }
    None
}

unsafe fn req_cstr_to_path(ptr: *const c_char, name: &str) -> Result<PathBuf, MiaoFfiResult> {
    if ptr.is_null() {
        return Err(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不能为空"),
        ));
    }
    let s = CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不是合法 UTF-8"),
        )
    })?;
    if s.trim().is_empty() {
        return Err(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不能为空字符串"),
        ));
    }
    Ok(PathBuf::from(s))
}

unsafe fn opt_cstr_to_path(
    ptr: *const c_char,
    name: &str,
) -> Result<Option<PathBuf>, MiaoFfiResult> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("{name} 不是合法 UTF-8"),
        )
    })?;
    if s.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(PathBuf::from(s)))
}

#[cfg(test)]
#[path = "media_tests.rs"]
mod tests;
