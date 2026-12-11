//! Lightbox 线性 scRGB `RGBA16F` 与 UltraHDR 双纹理零 CPU 合成 HDR 预览 FFI 桥接。

use std::ffi::c_char;
use std::mem::ManuallyDrop;
use std::ptr;

use miaopic_core::media::{HdrPreviewFrame, Router};

use crate::error::{free_ffi_result, into_c_string, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{check_volume_offline, req_path};

/// Lightbox GPU 预览解码结果：
/// - `has_gain_map_dual == false`：`rgba16f_*` 承载线性 `RGBA16F`（`color_space`: `0 = scRGB`, `1 = Linear Display P3`）
/// - `has_gain_map_dual == true`：`base_rgba8_*` + `gainmap_rgba8_*` 承载 UltraHDR 零 CPU 合成双纹理
#[repr(C)]
pub struct MiaoFfiHdrImageResult {
    pub status: MiaoFfiResult,
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub is_hdr: bool,
    pub color_space: u8,
    pub max_nits: f32,
    pub hdr_kind: *mut c_char,
    pub profile_label: *mut c_char,
    pub rgba16f_ptr: *mut u16,
    pub rgba16f_len: usize,
    pub rgba16f_cap: usize,
    // ---- UltraHDR 零 CPU 合成双纹理载荷 ----
    pub has_gain_map_dual: bool,
    pub base_primaries: u8,
    pub base_rgba8_ptr: *mut u8,
    pub base_rgba8_len: usize,
    pub base_rgba8_cap: usize,
    pub gainmap_width: u32,
    pub gainmap_height: u32,
    pub gainmap_rgba8_ptr: *mut u8,
    pub gainmap_rgba8_len: usize,
    pub gainmap_rgba8_cap: usize,
    pub gain_map_min: [f32; 3],
    pub gain_map_max: [f32; 3],
    pub gain_map_gamma: [f32; 3],
    pub gain_map_offset_sdr: [f32; 3],
    pub gain_map_offset_hdr: [f32; 3],
    pub hdr_capacity_min: f32,
    pub hdr_capacity_max: f32,
}

impl MiaoFfiHdrImageResult {
    fn from_error(status: MiaoFfiResult) -> Self {
        Self {
            status,
            width: 0,
            height: 0,
            bit_depth: 0,
            is_hdr: false,
            color_space: 0,
            max_nits: 203.0,
            hdr_kind: ptr::null_mut(),
            profile_label: ptr::null_mut(),
            rgba16f_ptr: ptr::null_mut(),
            rgba16f_len: 0,
            rgba16f_cap: 0,
            has_gain_map_dual: false,
            base_primaries: 0,
            base_rgba8_ptr: ptr::null_mut(),
            base_rgba8_len: 0,
            base_rgba8_cap: 0,
            gainmap_width: 0,
            gainmap_height: 0,
            gainmap_rgba8_ptr: ptr::null_mut(),
            gainmap_rgba8_len: 0,
            gainmap_rgba8_cap: 0,
            gain_map_min: [0.0; 3],
            gain_map_max: [0.0; 3],
            gain_map_gamma: [1.0; 3],
            gain_map_offset_sdr: [1.0 / 64.0; 3],
            gain_map_offset_hdr: [1.0 / 64.0; 3],
            hdr_capacity_min: 0.0,
            hdr_capacity_max: 0.0,
        }
    }
}

unsafe fn free_rgba16f_vec_buffer(ptr: *mut u16, len: usize, cap: usize) {
    if !ptr.is_null() && cap > 0 {
        drop(Vec::from_raw_parts(ptr, len, cap));
    }
}

unsafe fn free_u8_vec_buffer(ptr: *mut u8, len: usize, cap: usize) {
    if !ptr.is_null() && cap > 0 {
        drop(Vec::from_raw_parts(ptr, len, cap));
    }
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_rgba16f_vec_free(ptr: *mut u16, len: usize, cap: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        free_rgba16f_vec_buffer(ptr, len, cap);
    }));
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_rgba16f_free(ptr: *mut u16, len: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        free_rgba16f_vec_buffer(ptr, len, len);
    }));
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_hdr_image_result_free(result: MiaoFfiHdrImageResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        free_ffi_result(result.status);
        for p in [result.hdr_kind, result.profile_label] {
            if !p.is_null() {
                drop(std::ffi::CString::from_raw(p));
            }
        }
        let cap16 = if result.rgba16f_cap > 0 { result.rgba16f_cap } else { result.rgba16f_len };
        free_rgba16f_vec_buffer(result.rgba16f_ptr, result.rgba16f_len, cap16);

        let bcap = if result.base_rgba8_cap > 0 { result.base_rgba8_cap } else { result.base_rgba8_len };
        free_u8_vec_buffer(result.base_rgba8_ptr, result.base_rgba8_len, bcap);

        let gcap = if result.gainmap_rgba8_cap > 0 {
            result.gainmap_rgba8_cap
        } else {
            result.gainmap_rgba8_len
        };
        free_u8_vec_buffer(result.gainmap_rgba8_ptr, result.gainmap_rgba8_len, gcap);
    }));
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_media_resolve_hdr_preview(
    source_path: *const c_char,
    requested_max_edge: u32,
    raw_linear_develop: bool,
) -> MiaoFfiHdrImageResult {
    miaopic_media_resolve_hdr_preview_cancellable(0, source_path, requested_max_edge, raw_linear_develop)
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_media_resolve_hdr_preview_cancellable(
    task_id: u64,
    source_path: *const c_char,
    requested_max_edge: u32,
    raw_linear_develop: bool,
) -> MiaoFfiHdrImageResult {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let src = match req_path(source_path, "source_path") {
            Ok(p) => p,
            Err(err) => return MiaoFfiHdrImageResult::from_error(err),
        };
        if let Some(offline_err) = check_volume_offline(&src) {
            return MiaoFfiHdrImageResult::from_error(MiaoFfiResult::from_core_error(&offline_err));
        }
        let _cancel_guard = crate::media::PreviewCancelGuard::register(task_id);
        let cancel_ref = _cancel_guard.as_ref().map(|g| g.flag());
        let router = Router::new(std::env::temp_dir().join("miaopic-hdr-nocache"));
        let frame = match router.decode_hdr_preview_frame_cancellable(
            &src,
            requested_max_edge,
            raw_linear_develop,
            cancel_ref,
        ) {
            Ok(v) => v,
            Err(err) => return MiaoFfiHdrImageResult::from_error(MiaoFfiResult::from_core_error(&err)),
        };

        match frame {
            HdrPreviewFrame::Linear(hdr_img) => {
                let mut md = ManuallyDrop::new(hdr_img.rgba16f);
                let mut out = MiaoFfiHdrImageResult::from_error(MiaoFfiResult::ok());
                out.width = hdr_img.width;
                out.height = hdr_img.height;
                out.bit_depth = hdr_img.bit_depth;
                out.is_hdr = hdr_img.kind.is_hdr();
                out.color_space = hdr_img.color_space.as_u8();
                out.max_nits = hdr_img.max_nits;
                out.hdr_kind = into_c_string(hdr_img.kind.as_db_str());
                out.profile_label = into_c_string(&hdr_img.profile_label);
                out.rgba16f_ptr = md.as_mut_ptr();
                out.rgba16f_len = md.len();
                out.rgba16f_cap = md.capacity();
                out
            }
            HdrPreviewFrame::GainMapDual(dual) => {
                let mut md_base = ManuallyDrop::new(dual.base_rgba8);
                let mut md_gm = ManuallyDrop::new(dual.gainmap_rgba8);
                let mut out = MiaoFfiHdrImageResult::from_error(MiaoFfiResult::ok());
                out.width = dual.width;
                out.height = dual.height;
                out.bit_depth = 10;
                out.is_hdr = true;
                out.color_space = if dual.base_primaries == 1 { 1 } else { 0 };
                out.max_nits = dual.max_nits;
                out.hdr_kind = into_c_string("gain_map");
                out.profile_label = into_c_string(&dual.profile_label);
                out.has_gain_map_dual = true;
                out.base_primaries = dual.base_primaries;
                out.base_rgba8_ptr = md_base.as_mut_ptr();
                out.base_rgba8_len = md_base.len();
                out.base_rgba8_cap = md_base.capacity();
                out.gainmap_width = dual.gainmap_width;
                out.gainmap_height = dual.gainmap_height;
                out.gainmap_rgba8_ptr = md_gm.as_mut_ptr();
                out.gainmap_rgba8_len = md_gm.len();
                out.gainmap_rgba8_cap = md_gm.capacity();
                out.gain_map_min = dual.params.gain_map_min;
                out.gain_map_max = dual.params.gain_map_max;
                out.gain_map_gamma = dual.params.gamma;
                out.gain_map_offset_sdr = dual.params.offset_sdr;
                out.gain_map_offset_hdr = dual.params.offset_hdr;
                out.hdr_capacity_min = dual.params.hdr_capacity_min;
                out.hdr_capacity_max = dual.params.hdr_capacity_max;
                out
            }
        }
    }))
    .unwrap_or_else(|_| {
        MiaoFfiHdrImageResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            "Rust HDR 预览解码发生未知 panic",
        ))
    })
}
