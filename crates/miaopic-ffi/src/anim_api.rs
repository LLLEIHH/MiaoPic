//! 动图流式双缓冲 C ABI（`anim_probe` / `anim_open` / `anim_next_frame` / `anim_reset` / `anim_close`）。
//!
//! 每帧通过 `ManuallyDrop` 零拷贝移交预乘 `RGBA8888` 像素缓冲给 Qt6 `QImage`，调用方释放后自动归还 Rust 堆。

use std::ffi::c_char;
use std::ptr;
use std::sync::Mutex;

use miaopic_core::media::anim::{self, AnimationStream};

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{check_volume_offline, ffi_try, json_ok, req_path};
use crate::media::into_raw_vec_u8;

/// 不透明动图流句柄（内部由 `Mutex` 保护，允许后台线程推进帧、主线程随时关闭）。
pub struct MiaoAnimHandle {
    stream: Mutex<AnimationStream>,
}

/// 单帧动图零拷贝解码结果。
#[repr(C)]
pub struct MiaoFfiAnimFrameResult {
    pub status: MiaoFfiResult,
    pub width: u32,
    pub height: u32,
    pub delay_ms: u32,
    pub frame_index: u32,
    pub frame_count: u32,
    pub is_eof: bool,
    pub premultiplied: bool,
    pub rgba_ptr: *mut u8,
    pub rgba_len: usize,
    pub rgba_cap: usize,
}

impl MiaoFfiAnimFrameResult {
    fn from_error(status: MiaoFfiResult) -> Self {
        Self {
            status,
            width: 0,
            height: 0,
            delay_ms: 0,
            frame_index: 0,
            frame_count: 0,
            is_eof: false,
            premultiplied: false,
            rgba_ptr: ptr::null_mut(),
            rgba_len: 0,
            rgba_cap: 0,
        }
    }

    fn eof() -> Self {
        Self {
            status: MiaoFfiResult::ok(),
            width: 0,
            height: 0,
            delay_ms: 0,
            frame_index: 0,
            frame_count: 0,
            is_eof: true,
            premultiplied: false,
            rgba_ptr: ptr::null_mut(),
            rgba_len: 0,
            rgba_cap: 0,
        }
    }
}

/// 零全帧解码探测文件是否为多帧动图（返回 JSON：`{ animated, format, width, height, frameCount, loopCount }`）。
///
/// # Safety
/// `source_path` 必须为有效 NUL 结尾 UTF-8 C 字符串指针。
#[no_mangle]
pub unsafe extern "C" fn miaopic_anim_probe(source_path: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        let src = req_path(source_path, "source_path")?;
        if let Some(offline_err) = check_volume_offline(&src) {
            return Err(MiaoFfiResult::from_core_error(&offline_err));
        }
        let info = anim::probe_animation(&src).map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        Ok(json_ok(&info))
    })
}

/// 打开流式双缓冲动图句柄（`max_edge = 0` 表示保留原始分辨率；输出句柄须经 `miaopic_anim_close` 释放）。
///
/// # Safety
/// `source_path` 须为有效 UTF-8 C 字符串，`out_handle` 须为有效可写非空指针。
#[no_mangle]
pub unsafe extern "C" fn miaopic_anim_open(
    source_path: *const c_char,
    max_edge: u32,
    out_handle: *mut *mut MiaoAnimHandle,
) -> MiaoFfiResult {
    ffi_try(|| {
        if out_handle.is_null() {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "out_handle 不能为空指针",
            ));
        }
        *out_handle = ptr::null_mut();
        let src = req_path(source_path, "source_path")?;
        if let Some(offline_err) = check_volume_offline(&src) {
            return Err(MiaoFfiResult::from_core_error(&offline_err));
        }
        let stream = AnimationStream::open(&src, max_edge)
            .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        let boxed = Box::new(MiaoAnimHandle { stream: Mutex::new(stream) });
        *out_handle = Box::into_raw(boxed);
        Ok(MiaoFfiResult::ok())
    })
}

/// 读取流式动图下一帧（预乘 `RGBA8888` 零拷贝移交；到达流尾时返回 `is_eof = true`）。
///
/// # Safety
/// `handle` 须由 `miaopic_anim_open` 创建且尚未经 `miaopic_anim_close` 释放。
#[no_mangle]
pub unsafe extern "C" fn miaopic_anim_next_frame(handle: *mut MiaoAnimHandle) -> MiaoFfiAnimFrameResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle.is_null() {
            return MiaoFfiAnimFrameResult::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "anim handle 为空指针",
            ));
        }
        let h = &*handle;
        let mut guard = h.stream.lock().unwrap_or_else(|e| e.into_inner());
        match guard.next_frame() {
            Ok(Some(frame)) => {
                let (rgba_ptr, rgba_len, rgba_cap) = into_raw_vec_u8(frame.rgba_premul);
                MiaoFfiAnimFrameResult {
                    status: MiaoFfiResult::ok(),
                    width: frame.width,
                    height: frame.height,
                    delay_ms: frame.delay_ms,
                    frame_index: frame.frame_index,
                    frame_count: frame.frame_count,
                    is_eof: false,
                    premultiplied: true,
                    rgba_ptr,
                    rgba_len,
                    rgba_cap,
                }
            }
            Ok(None) => MiaoFfiAnimFrameResult::eof(),
            Err(e) => MiaoFfiAnimFrameResult::from_error(MiaoFfiResult::from_core_error(&e)),
        }
    }));
    inner.unwrap_or_else(|_| {
        MiaoFfiAnimFrameResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            "解码动图帧时发生异常",
        ))
    })
}

/// 重置流式动图句柄回到第 0 帧（无缝循环播放）。
///
/// # Safety
/// `handle` 须为有效且尚未释放的 `MiaoAnimHandle` 指针。
#[no_mangle]
pub unsafe extern "C" fn miaopic_anim_reset(handle: *mut MiaoAnimHandle) -> MiaoFfiResult {
    ffi_try(|| {
        if handle.is_null() {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "anim handle 为空指针",
            ));
        }
        let h = &*handle;
        h.stream
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset()
            .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        Ok(MiaoFfiResult::ok())
    })
}

/// 释放流式动图句柄及内部双缓冲内存（允许传入空指针，幂等安全）。
///
/// # Safety
/// `handle` 须为空或由 `miaopic_anim_open` 分配且仅释放一次。
#[no_mangle]
pub unsafe extern "C" fn miaopic_anim_close(handle: *mut MiaoAnimHandle) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !handle.is_null() {
            drop(Box::from_raw(handle));
        }
    }));
}

/// 释放 `MiaoFfiAnimFrameResult` 中未被零拷贝接管的缓冲与状态字符串。
///
/// # Safety
/// 只能释放由 `miaopic_anim_next_frame` 返回的结果，且不可重复释放。
#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_anim_frame_free(res: MiaoFfiAnimFrameResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::error::free_ffi_result(res.status);
        if !res.rgba_ptr.is_null() && res.rgba_len > 0 {
            let cap = if res.rgba_cap > 0 { res.rgba_cap } else { res.rgba_len };
            drop(Vec::from_raw_parts(res.rgba_ptr, res.rgba_len, cap));
        }
    }));
}
