//! 动图流式双缓冲 C ABI（`anim_probe` / `anim_open` / `anim_next_frame` / `anim_reset` / `anim_close`）。
//!
//! 每帧通过 `ManuallyDrop` 零拷贝移交预乘 `RGBA8888` 像素缓冲给 Qt6 `QImage`，调用方释放后自动归还 Rust 堆。

use std::collections::HashMap;
use std::ffi::c_char;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use miaopic_core::media::anim::{self, AnimationStream};

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{check_volume_offline, ffi_try, json_ok, req_path};
use crate::media::{free_rgba_vec_buffer, into_raw_vec_u8};

/// 全局动图句柄注册表：用单调递增的非空对齐令牌替换裸指针 `Box::from_raw`，
/// 彻底根除后台推进帧与主线程并发 `miaopic_anim_close` 导致的 UAF 与 Double-Free。
static ANIM_TABLE: LazyLock<RwLock<HashMap<usize, Arc<MiaoAnimHandle>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static NEXT_ANIM_TOKEN: AtomicUsize = AtomicUsize::new(0x1000);

/// 不透明动图流句柄（内部由 `Mutex` 保护，允许后台线程推进帧、主线程随时关闭）。
pub struct MiaoAnimHandle {
    stream: Mutex<AnimationStream>,
}

impl MiaoAnimHandle {
    fn register(stream: AnimationStream) -> *mut MiaoAnimHandle {
        let token = loop {
            let t = NEXT_ANIM_TOKEN.fetch_add(8, Ordering::Relaxed);
            if t != 0 {
                break t;
            }
        };
        let arc = Arc::new(Self { stream: Mutex::new(stream) });
        let mut table = ANIM_TABLE.write().unwrap_or_else(|p| p.into_inner());
        table.insert(token, arc);
        token as *mut MiaoAnimHandle
    }

    fn lookup(raw: *const MiaoAnimHandle) -> Result<Arc<MiaoAnimHandle>, MiaoFfiResult> {
        if raw.is_null() {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "anim handle 为空指针",
            ));
        }
        let token = raw as usize;
        let table = ANIM_TABLE.read().unwrap_or_else(|p| p.into_inner());
        table.get(&token).cloned().ok_or_else(|| {
            MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "anim handle 无效或已关闭",
            )
        })
    }

    fn close_raw(raw: *mut MiaoAnimHandle) {
        if raw.is_null() {
            return;
        }
        let token = raw as usize;
        let removed = {
            let mut table = ANIM_TABLE.write().unwrap_or_else(|p| p.into_inner());
            table.remove(&token)
        };
        drop(removed);
    }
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
        *out_handle = MiaoAnimHandle::register(stream);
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
        let h = match MiaoAnimHandle::lookup(handle) {
            Ok(h) => h,
            Err(err) => return MiaoFfiAnimFrameResult::from_error(err),
        };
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
        let h = MiaoAnimHandle::lookup(handle)?;
        h.stream
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset()
            .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        Ok(MiaoFfiResult::ok())
    })
}

/// 释放流式动图句柄及内部双缓冲内存（允许传入空指针或重复调用，幂等且线程安全）。
///
/// # Safety
/// `handle` 可为空或由 `miaopic_anim_open` 分配的不透明句柄令牌。
#[no_mangle]
pub unsafe extern "C" fn miaopic_anim_close(handle: *mut MiaoAnimHandle) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        MiaoAnimHandle::close_raw(handle);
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
        let cap = if res.rgba_cap > 0 { res.rgba_cap } else { res.rgba_len };
        free_rgba_vec_buffer(res.rgba_ptr, res.rgba_len, cap);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    /// 最小合法 1×1 两帧 GIF89a（帧 0 红色、帧 1 蓝色）。
    const TINY_2FRAME_GIF: &[u8] = &[
        b'G', b'I', b'F', b'8', b'9', b'a', // Header
        0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, // LSD: 1x1, 2-color GCT
        0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, // GCT: red, blue
        0x21, 0xF9, 0x04, 0x00, 0x05, 0x00, 0x00, 0x00, // GCE frame 0
        0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, // ID frame 0
        0x02, 0x02, 0x44, 0x01, 0x00, // LZW pixel 0
        0x21, 0xF9, 0x04, 0x00, 0x05, 0x00, 0x00, 0x00, // GCE frame 1
        0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, // ID frame 1
        0x02, 0x02, 0x4C, 0x01, 0x00, // LZW pixel 1
        0x3B, // Trailer
    ];

    #[test]
    fn anim_handle_close_is_idempotent_and_rejects_use_after_close() {
        let tmp = tempfile::tempdir().unwrap();
        let gif_path = tmp.path().join("tiny.gif");
        std::fs::write(&gif_path, TINY_2FRAME_GIF).unwrap();
        let src_c = CString::new(gif_path.to_string_lossy().as_ref()).unwrap();

        unsafe {
            let mut handle: *mut MiaoAnimHandle = ptr::null_mut();
            let open_res = miaopic_anim_open(src_c.as_ptr(), 0, &mut handle);
            assert_eq!(open_res.code, MiaoFfiErrorCode::Ok);
            assert!(!handle.is_null());
            crate::error::free_ffi_result(open_res);

            let f0 = miaopic_anim_next_frame(handle);
            assert_eq!(f0.status.code, MiaoFfiErrorCode::Ok);
            assert!(!f0.is_eof);
            assert_eq!((f0.width, f0.height), (1, 1));
            miaopic_ffi_anim_frame_free(f0);

            // 连续两次关闭必须幂等安全（零 Double-Free）
            miaopic_anim_close(handle);
            miaopic_anim_close(handle);
            miaopic_anim_close(ptr::null_mut());

            // 关闭后继续访问必须返回 InvalidArgs（零 UAF）
            let after = miaopic_anim_next_frame(handle);
            assert_eq!(after.status.code, MiaoFfiErrorCode::InvalidArgs);
            miaopic_ffi_anim_frame_free(after);

            let reset_after = miaopic_anim_reset(handle);
            assert_eq!(reset_after.code, MiaoFfiErrorCode::InvalidArgs);
            crate::error::free_ffi_result(reset_after);
        }
    }
}
