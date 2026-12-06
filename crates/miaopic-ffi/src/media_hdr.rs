//! Lightbox 线性 scRGB `RGBA16F` HDR 预览 FFI 桥接。
//!
//! 拆出独立模块以严守单文件 ≤ 400 行，内存所有权约定与 `MiaoFfiImageResult` 一致：
//! - C++ 侧可直接将 `rgba16f_ptr` / `rgba16f_len` 拷贝或移交至 GPU `QRhiTexture::RGBA16F` 上传，
//!   随后调用 `miaopic_ffi_rgba16f_free` 与 `miaopic_ffi_hdr_image_result_free` 释放。

use std::ffi::{c_char, CStr};
use std::path::{Component, Path, PathBuf};
use std::ptr;

use miaopic_core::error::MiaoError;
use miaopic_core::media::Router;

use crate::error::{free_ffi_result, into_c_string, MiaoFfiErrorCode, MiaoFfiResult};

/// Lightbox 线性 scRGB `RGBA16F` 图像解码结果。
#[repr(C)]
pub struct MiaoFfiHdrImageResult {
    pub status: MiaoFfiResult,
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub is_hdr: bool,
    pub max_nits: f32,
    pub hdr_kind: *mut c_char,
    pub profile_label: *mut c_char,
    pub rgba16f_ptr: *mut u16,
    /// `u16` 元素数量（`width * height * 4`，字节数 = `rgba16f_len * 2`）
    pub rgba16f_len: usize,
}

impl MiaoFfiHdrImageResult {
    fn from_error(status: MiaoFfiResult) -> Self {
        Self {
            status,
            width: 0,
            height: 0,
            bit_depth: 0,
            is_hdr: false,
            max_nits: 203.0,
            hdr_kind: ptr::null_mut(),
            profile_label: ptr::null_mut(),
            rgba16f_ptr: ptr::null_mut(),
            rgba16f_len: 0,
        }
    }
}

/// 释放由 Rust 分配的 `RGBA16F`（`u16` 切片）缓冲。
///
/// # Safety
/// `ptr` 与 `len` 必须来自本动态库 `MiaoFfiHdrImageResult`，且仅释放一次。
pub(crate) unsafe fn free_rgba16f_buffer(ptr: *mut u16, len: usize) {
    if !ptr.is_null() && len > 0 {
        let slice_ptr = ptr::slice_from_raw_parts_mut(ptr, len);
        drop(Box::from_raw(slice_ptr));
    }
}

/// 释放 `MiaoFfiHdrImageResult` 内的全部堆分配字段。
///
/// # Safety
/// 所有非空指针必须来自本动态库，且不得重复释放。
pub(crate) unsafe fn free_hdr_image_result(result: MiaoFfiHdrImageResult) {
    free_ffi_result(result.status);
    if !result.hdr_kind.is_null() {
        drop(std::ffi::CString::from_raw(result.hdr_kind));
    }
    if !result.profile_label.is_null() {
        drop(std::ffi::CString::from_raw(result.profile_label));
    }
    free_rgba16f_buffer(result.rgba16f_ptr, result.rgba16f_len);
}

/// 实时解码 HDR 图像为线性 scRGB `RGBA16F` 供 Qt 6 RHI 纹理上传（兼容旧接口，不可取消）。
///
/// # Safety
/// `source_path` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
pub(crate) unsafe fn resolve_hdr_preview_impl(
    source_path: *const c_char,
    requested_max_edge: u32,
    raw_linear_develop: bool,
) -> MiaoFfiHdrImageResult {
    resolve_hdr_preview_cancellable_impl(0, source_path, requested_max_edge, raw_linear_develop)
}

/// 可中断版本的 HDR 线性 `RGBA16F` 预览解码（配合 `miaopic_preview_cancel(task_id)` 使用）。
///
/// # Safety
/// `source_path` 必须为非空有效 NUL 结尾 UTF-8 C 字符串。
pub(crate) unsafe fn resolve_hdr_preview_cancellable_impl(
    task_id: u64,
    source_path: *const c_char,
    requested_max_edge: u32,
    raw_linear_develop: bool,
) -> MiaoFfiHdrImageResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if source_path.is_null() {
            return MiaoFfiHdrImageResult::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "source_path 不能为空",
            ));
        }
        let s = match CStr::from_ptr(source_path).to_str() {
            Ok(v) if !v.trim().is_empty() => v,
            _ => {
                return MiaoFfiHdrImageResult::from_error(MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    "source_path 不是合法非空 UTF-8",
                ));
            }
        };
        let src = PathBuf::from(s);
        if let Some(offline_err) = check_volume_offline(&src) {
            return MiaoFfiHdrImageResult::from_error(MiaoFfiResult::from_core_error(&offline_err));
        }

        let _cancel_guard = crate::media::PreviewCancelGuard::register(task_id);
        let cancel_ref = _cancel_guard.as_ref().map(|g| g.flag());

        // Lightbox 线性 RGBA16F 不落盘缓存，传入临时占位路径即可
        let router = Router::new(std::env::temp_dir().join("miaopic-hdr-nocache"));
        let hdr_img = match router.decode_hdr_preview_cancellable(
            &src,
            requested_max_edge,
            raw_linear_develop,
            cancel_ref,
        ) {
            Ok(v) => v,
            Err(err) => {
                return MiaoFfiHdrImageResult::from_error(MiaoFfiResult::from_core_error(&err));
            }
        };

        let boxed: Box<[u16]> = hdr_img.rgba16f.into_boxed_slice();
        let rgba16f_len = boxed.len();
        let rgba16f_ptr = Box::into_raw(boxed) as *mut u16;

        MiaoFfiHdrImageResult {
            status: MiaoFfiResult::ok(),
            width: hdr_img.width,
            height: hdr_img.height,
            bit_depth: hdr_img.bit_depth,
            is_hdr: hdr_img.kind.is_hdr(),
            max_nits: hdr_img.max_nits,
            hdr_kind: into_c_string(hdr_img.kind.as_db_str()),
            profile_label: into_c_string(&hdr_img.profile_label),
            rgba16f_ptr,
            rgba16f_len,
        }
    }));

    match inner {
        Ok(res) => res,
        Err(_) => MiaoFfiHdrImageResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            "Rust HDR 预览解码发生未知 panic",
        )),
    }
}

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
