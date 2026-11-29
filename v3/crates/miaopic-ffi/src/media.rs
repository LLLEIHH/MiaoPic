//! 媒体缩略图 / 高清预览图 FFI 桥接（Step 0.2）。
//!
//! 复用 `miaopic-core::media::Router`（Tier 1 原生 + ImageMagick Tier 2 兜底 + BLAKE3 WebP 磁盘缓存），
//! 直接向 C++ `QQuickAsyncImageProvider` 返回 RGBA8 像素缓冲，实现零 Base64 / 零 HTTP 协议栈出图。

use std::ffi::{c_char, CStr};
use std::path::{Component, Path, PathBuf};
use std::ptr;

use miaopic_core::error::MiaoError;
use miaopic_core::media::magick;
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
    pub color_mode: *mut c_char,
    pub cache_path: *mut c_char,
    pub source_hash: *mut c_char,
    pub rgba_ptr: *mut u8,
    pub rgba_len: usize,
}

impl MiaoFfiImageResult {
    fn from_error(status: MiaoFfiResult) -> Self {
        Self {
            status,
            width: 0,
            height: 0,
            natural_width: 0,
            natural_height: 0,
            bit_depth: 0,
            from_cache: false,
            color_mode: ptr::null_mut(),
            cache_path: ptr::null_mut(),
            source_hash: ptr::null_mut(),
            rgba_ptr: ptr::null_mut(),
            rgba_len: 0,
        }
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
    free_rgba_buffer(result.rgba_ptr, result.rgba_len);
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
        color_mode: into_c_string(&outcome.color_mode),
        cache_path: into_c_string(&outcome.path.to_string_lossy()),
        source_hash: into_c_string(&outcome.source_hash),
        rgba_ptr,
        rgba_len,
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
