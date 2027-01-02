//! 媒体高清预览、源文件像素采样与 L3 动态插件 FFI 桥接。

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use miaopic_core::media::preview::{PreviewDirectFfiOutcome, PreviewPixelPayload};
use miaopic_core::media::Router;

use crate::error::{free_ffi_result, into_c_string, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{check_volume_offline, ffi_try, json_ok, req_path};

/// 缩略图 / 预览图解析结果（含零拷贝 RGBA8 像素缓冲与缓存元信息）。
#[repr(C)]
pub struct MiaoFfiImageResult {
    pub status: MiaoFfiResult,
    pub width: u32,
    pub height: u32,
    pub natural_width: u32,
    pub natural_height: u32,
    pub bit_depth: u8,
    pub from_cache: bool,
    pub premultiplied: bool,
    pub is_cropped: bool,
    pub thumb_bucket: u32,
    pub thumb_tier: u8,
    pub upgrade_pending: bool,
    pub color_mode: *mut c_char,
    pub cache_path: *mut c_char,
    pub source_hash: *mut c_char,
    pub rgba_ptr: *mut u8,
    pub rgba_len: usize,
    pub rgba_cap: usize,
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
            rgba_cap: 0,
            rgba_arc_ctx: ptr::null_mut(),
        }
    }

    pub(crate) fn empty_miss() -> Self {
        Self::from_error(MiaoFfiResult::ok())
    }
}

pub(crate) unsafe fn free_rgba_vec_buffer(ptr: *mut u8, len: usize, cap: usize) {
    if !ptr.is_null() && cap > 0 {
        drop(Vec::from_raw_parts(ptr, len, cap));
    }
}

pub(crate) unsafe fn free_rgba_arc_buffer(ctx: *mut c_void) {
    if !ctx.is_null() {
        drop(Box::from_raw(ctx.cast::<Arc<[u8]>>()));
    }
}

/// 零拷贝移交 `Vec<u8>` 完整所有权 token `(ptr, len, cap)`，消除 `into_boxed_slice()` 缩容重分配拷贝。
pub(crate) fn into_raw_vec_u8(buf: Vec<u8>) -> (*mut u8, usize, usize) {
    let mut md = std::mem::ManuallyDrop::new(buf);
    (md.as_mut_ptr(), md.len(), md.capacity())
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_rgba_vec_free(ptr: *mut u8, len: usize, cap: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        free_rgba_vec_buffer(ptr, len, cap);
    }));
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_rgba_arc_free(ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| free_rgba_arc_buffer(ctx)));
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_image_result_free(result: MiaoFfiImageResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        free_ffi_result(result.status);
        for p in [result.color_mode, result.cache_path, result.source_hash] {
            if !p.is_null() {
                drop(std::ffi::CString::from_raw(p));
            }
        }
        if !result.rgba_arc_ctx.is_null() {
            free_rgba_arc_buffer(result.rgba_arc_ctx);
        } else {
            let cap = if result.rgba_cap > 0 { result.rgba_cap } else { result.rgba_len };
            free_rgba_vec_buffer(result.rgba_ptr, result.rgba_len, cap);
        }
    }));
}

struct PreviewCancelState {
    active: HashMap<u64, Arc<AtomicBool>>,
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

pub(crate) struct PreviewCancelGuard {
    task_id: u64,
    flag: Arc<AtomicBool>,
}

impl PreviewCancelGuard {
    pub(crate) fn register(task_id: u64) -> Option<Self> {
        if task_id == 0 {
            return None;
        }
        let mut state = preview_cancel_table().lock().unwrap_or_else(|e| e.into_inner());
        let already_cancelled = state
            .pre_cancelled
            .iter()
            .position(|&id| id == task_id)
            .map(|pos| {
                state.pre_cancelled.remove(pos);
                true
            })
            .unwrap_or(false);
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
        let mut state = preview_cancel_table().lock().unwrap_or_else(|e| e.into_inner());
        state.active.remove(&self.task_id);
    }
}

#[no_mangle]
pub extern "C" fn miaopic_preview_cancel(task_id: u64) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if task_id == 0 {
            return;
        }
        let mut state = preview_cancel_table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flag) = state.active.get(&task_id) {
            flag.store(true, Ordering::Relaxed);
        } else if !state.pre_cancelled.contains(&task_id) {
            if state.pre_cancelled.len() >= 256 {
                state.pre_cancelled.pop_front();
            }
            state.pre_cancelled.push_back(task_id);
        }
    }));
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_media_resolve_preview_fast(
    task_id: u64,
    source_path: *const c_char,
    cache_root: *const c_char,
    known_file_hash: *const c_char,
    requested_max_edge: u32,
) -> MiaoFfiImageResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let src = match req_path(source_path, "source_path") {
            Ok(p) => p,
            Err(err) => return MiaoFfiImageResult::from_error(err),
        };
        let cache_dir = match req_path(cache_root, "cache_root") {
            Ok(p) => p,
            Err(err) => return MiaoFfiImageResult::from_error(err),
        };
        let known_hash = (!known_file_hash.is_null()).then(|| {
            CStr::from_ptr(known_file_hash)
                .to_str()
                .ok()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        }).flatten();

        if let Some(offline_err) = check_volume_offline(&src) {
            return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&offline_err));
        }
        let _cancel_guard = PreviewCancelGuard::register(task_id);
        let cancel_ref = _cancel_guard.as_ref().map(|g| g.flag());
        match Router::new(cache_dir).decode_preview_direct_ffi(&src, known_hash.as_deref(), requested_max_edge, cancel_ref) {
            Ok(out) => pack_direct_preview_result(out),
            Err(err) => MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    }));
    inner.unwrap_or_else(|payload| {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "Rust 高清预览解码发生未知 panic".to_string());
        MiaoFfiImageResult::from_error(MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, format!("panic: {detail}")))
    })
}

fn pack_direct_preview_result(out: PreviewDirectFfiOutcome) -> MiaoFfiImageResult {
    let (width, height) = (out.width, out.height);
    let (rgba_ptr, rgba_len, rgba_cap, rgba_arc_ctx) = match out.pixels {
        PreviewPixelPayload::Owned(buf) => {
            let (p, l, c) = into_raw_vec_u8(buf);
            (p, l, c, ptr::null_mut())
        }
        PreviewPixelPayload::Shared(arc) => {
            let ptr = arc.as_ptr() as *mut u8;
            let len = arc.len();
            let ctx = Box::into_raw(Box::new(arc)).cast::<c_void>();
            (ptr, len, len, ctx)
        }
    };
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
        rgba_cap,
        rgba_arc_ctx,
    }
}

/// 按归一化坐标 `(norm_x, norm_y)` 单点回查源文件原始色值（CMYK PSD/TIFF/JPEG 返回真实 `C/M/Y/K %`）。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_sample_source_pixel(
    source_path: *const c_char,
    norm_x: f64,
    norm_y: f64,
) -> MiaoFfiResult {
    ffi_try(|| {
        let src = req_path(source_path, "source_path")?;
        if let Some(offline_err) = check_volume_offline(&src) {
            return Err(MiaoFfiResult::from_core_error(&offline_err));
        }
        let sample = miaopic_core::media::sample_pixel::sample_source_pixel(&src, norm_x, norm_y)
            .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        Ok(json_ok(&sample))
    })
}

/// 释放吸管源文件像素缓存（关闭 Lightbox 或切库时调用）。
#[no_mangle]
pub extern "C" fn miaopic_media_clear_sample_cache() {
    let _ = std::panic::catch_unwind(miaopic_core::media::sample_pixel::clear_sample_source_cache);
}

/// 注册并扫描一个 L3 动态编解码插件目录（`miaopic_codec_*.dll/.so/.dylib`），返回当前宿主状态 JSON。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_register_l3_dir(dir_path: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = req_path(dir_path, "dir_path")?;
        let _ = miaopic_core::media::l3_host::register_search_dir(&dir);
        let status = miaopic_core::media::l3_host::host_status();
        Ok(json_ok(&status))
    })
}

/// 查询当前已常驻内存的 L3 动态编解码插件与 GPL-3.0 运行期门禁拦截清单（JSON）。
#[no_mangle]
pub extern "C" fn miaopic_media_list_l3_codecs() -> MiaoFfiResult {
    ffi_try(|| {
        let status = miaopic_core::media::l3_host::host_status();
        Ok(json_ok(&status))
    })
}

/// 配置并热重载/卸载视频播放引擎插件目录（`miaopic-video-ffmpeg`），返回 `{"available": bool, "libraryPath": string}`。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_configure_video_runtime(
    plugin_dir: *const c_char,
    enabled: bool,
) -> MiaoFfiResult {
    ffi_try(|| {
        let dir = crate::ffi_util::opt_path(plugin_dir, "plugin_dir")?;
        let (available, loaded) =
            miaopic_core::media::video::configure_video_runtime(dir.as_deref(), enabled);
        let library_path = loaded
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(json_ok(&serde_json::json!({
            "available": available,
            "libraryPath": library_path,
        })))
    })
}

/// 释放 Rust 核心视频桥接 DLL 句柄（卸载/更新插件前调用，不标记为停用）。
#[no_mangle]
pub extern "C" fn miaopic_media_unload_video_runtime() {
    let _ = std::panic::catch_unwind(miaopic_core::media::video::unload_video_bridge);
}

/// 查询当前 Rust 核心视频桥接是否就绪及已加载的动态库路径。
#[no_mangle]
pub extern "C" fn miaopic_media_video_runtime_status() -> MiaoFfiResult {
    ffi_try(|| {
        let (available, loaded) = miaopic_core::media::video::video_bridge_status();
        let library_path = loaded
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(json_ok(&serde_json::json!({
            "available": available,
            "libraryPath": library_path,
        })))
    })
}

/// 通用零拷贝字节缓冲返回结构（用于 HDR 视频帧离线编码等二进制载荷回传）。
#[repr(C)]
pub struct MiaoFfiBytesResult {
    pub status: MiaoFfiResult,
    pub data_ptr: *mut u8,
    pub data_len: usize,
    pub data_cap: usize,
}

impl MiaoFfiBytesResult {
    pub(crate) fn from_error(status: MiaoFfiResult) -> Self {
        Self {
            status,
            data_ptr: ptr::null_mut(),
            data_len: 0,
            data_cap: 0,
        }
    }

    pub(crate) fn from_bytes(buf: Vec<u8>) -> Self {
        if buf.is_empty() {
            return Self::from_error(MiaoFfiResult::ok());
        }
        let (data_ptr, data_len, data_cap) = into_raw_vec_u8(buf);
        Self {
            status: MiaoFfiResult::ok(),
            data_ptr,
            data_len,
            data_cap,
        }
    }
}

/// 将线性 scRGB `RGBA16F` 视频帧编码为 UltraHDR JPEG / OpenEXR / SDR PNG 字节流。
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn miaopic_media_encode_hdr_frame(
    rgba16f_ptr: *const u16,
    rgba16f_len: usize,
    width: u32,
    height: u32,
    max_nits: f32,
    format_utf8: *const c_char,
    quality: u8,
    exposure_ev: f32,
    tone_map_mode: i32,
) -> MiaoFfiBytesResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if rgba16f_ptr.is_null() || rgba16f_len == 0 {
            return MiaoFfiBytesResult::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "rgba16f_ptr 不能为空且长度必须大于 0",
            ));
        }
        if width == 0 || height == 0 {
            return MiaoFfiBytesResult::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "width 与 height 必须大于 0",
            ));
        }
        let fmt_str = if format_utf8.is_null() {
            "ultrahdr"
        } else {
            match CStr::from_ptr(format_utf8).to_str() {
                Ok(s) => s,
                Err(_) => {
                    return MiaoFfiBytesResult::from_error(MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        "format_utf8 不是合法 UTF-8",
                    ));
                }
            }
        };
        let format = miaopic_core::media::hdr::frame_encode::HdrFrameEncodeFormat::parse(fmt_str);
        let slice = std::slice::from_raw_parts(rgba16f_ptr, rgba16f_len);
        match miaopic_core::media::hdr::frame_encode::encode_hdr_frame_bytes(
            slice,
            width,
            height,
            max_nits,
            format,
            quality,
            exposure_ev,
            tone_map_mode,
        ) {
            Ok(bytes) => MiaoFfiBytesResult::from_bytes(bytes),
            Err(err) => MiaoFfiBytesResult::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    }));
    inner.unwrap_or_else(|payload| {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "Rust HDR 帧编码发生未知 panic".to_string());
        MiaoFfiBytesResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            format!("panic: {detail}"),
        ))
    })
}

/// 释放 `miaopic_media_encode_hdr_frame` 返回的 `MiaoFfiBytesResult` 及其底层字节缓冲区。
#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_bytes_result_free(result: MiaoFfiBytesResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        free_ffi_result(result.status);
        let cap = if result.data_cap > 0 { result.data_cap } else { result.data_len };
        free_rgba_vec_buffer(result.data_ptr, result.data_len, cap);
    }));
}

#[cfg(test)]
#[path = "media_tests.rs"]
mod tests;
