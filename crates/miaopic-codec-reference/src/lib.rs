//! MiaoPic 官方 L3 宿主内存托管动态编解码插件参考实现（`miaopic_codec_reference.dll`）。
//!
//! 生产级支持 TGA（未压缩/RLE 编解码）与 DDS（RGBA8/BGRA8/RGB8 与 DX10 `RGBA16F` 线性 HDR）。

mod dds;
mod tga;

use std::ffi::{c_char, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::slice;

use miaopic_codec_abi::{
    caps, MiaoCodecEncodeParams, MiaoCodecOutputSink, MiaoCodecPluginInfo, MiaoCodecProbeInfo,
    MiaoCodecStatus, MIAOPIC_CODEC_ABI_CURRENT,
};

const NAME_C: &[u8] = b"miaopic-codec-tga-dds\0";
const VERSION_C: &[u8] = b"2.0.0\0";
const SPDX_C: &[u8] = b"GPL-3.0-or-later\0";
const DECODE_EXTS_C: &[u8] = b"tga,dds\0";
const ENCODE_EXTS_C: &[u8] = b"tga\0";

const fn build_plugin_info() -> MiaoCodecPluginInfo {
    MiaoCodecPluginInfo {
        abi_version: MIAOPIC_CODEC_ABI_CURRENT,
        struct_size: std::mem::size_of::<MiaoCodecPluginInfo>() as u32,
        name: NAME_C.as_ptr().cast::<c_char>(),
        version: VERSION_C.as_ptr().cast::<c_char>(),
        spdx_license: SPDX_C.as_ptr().cast::<c_char>(),
        decode_exts_csv: DECODE_EXTS_C.as_ptr().cast::<c_char>(),
        encode_exts_csv: ENCODE_EXTS_C.as_ptr().cast::<c_char>(),
        caps_flags: caps::DECODE_RGBA8 | caps::DECODE_HDR_LINEAR | caps::ENCODE_RGBA8,
    }
}

#[no_mangle]
pub extern "C" fn miaopic_codec_plugin_info() -> MiaoCodecPluginInfo {
    catch_unwind(build_plugin_info).unwrap_or_else(|_| build_plugin_info())
}

/// 探测输入字节流的尺寸、像素格式及宿主所需缓冲区字节数。
///
/// # Safety
/// 调用方必须确保 `src_ptr` 指向至少 `src_len` 字节有效只读内存，`out_probe` 为有效可写指针，
/// 且 `ext_utf8` 为空指针或以 NUL 结尾的有效 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn miaopic_codec_probe(
    src_ptr: *const u8,
    src_len: usize,
    ext_utf8: *const c_char,
    _max_edge: u32,
    out_probe: *mut MiaoCodecProbeInfo,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if src_ptr.is_null() || src_len == 0 || out_probe.is_null() {
            return MiaoCodecStatus::InvalidArg as i32;
        }
        let bytes = slice::from_raw_parts(src_ptr, src_len);
        let ext = read_ext(ext_utf8);
        let probed = if ext == "dds" || bytes.starts_with(dds::DDS_MAGIC) {
            dds::probe_dds(bytes)
        } else if ext == "tga" {
            tga::probe_tga(bytes)
        } else {
            Err(MiaoCodecStatus::Unsupported)
        };
        match probed {
            Ok(info) => {
                *out_probe = info;
                MiaoCodecStatus::Ok as i32
            }
            Err(st) => st as i32,
        }
    }))
    .unwrap_or(MiaoCodecStatus::DecodeError as i32)
}

/// 将图像解码并写入宿主已分配的 `dst_pixels` 缓冲区。
///
/// # Safety
/// 调用方必须确保 `src_ptr`（`src_len` 字节）有效可读，`dst_pixels`（`dst_pixels_cap` 字节）
/// 有效可写且与输入不重叠，`out_written_icc` 为空指针或有效可写指针。
#[no_mangle]
pub unsafe extern "C" fn miaopic_codec_decode_into(
    src_ptr: *const u8,
    src_len: usize,
    ext_utf8: *const c_char,
    _max_edge: u32,
    dst_pixels: *mut u8,
    dst_pixels_cap: usize,
    _dst_icc: *mut u8,
    _dst_icc_cap: usize,
    out_written_icc: *mut usize,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if !out_written_icc.is_null() {
            *out_written_icc = 0;
        }
        if src_ptr.is_null() || src_len == 0 || dst_pixels.is_null() {
            return MiaoCodecStatus::InvalidArg as i32;
        }
        let bytes = slice::from_raw_parts(src_ptr, src_len);
        let dst = slice::from_raw_parts_mut(dst_pixels, dst_pixels_cap);
        let ext = read_ext(ext_utf8);
        let res = if ext == "dds" || bytes.starts_with(dds::DDS_MAGIC) {
            dds::decode_dds_into(bytes, dst)
        } else if ext == "tga" {
            tga::decode_tga_into(bytes, dst)
        } else {
            Err(MiaoCodecStatus::Unsupported)
        };
        match res {
            Ok(()) => MiaoCodecStatus::Ok as i32,
            Err(st) => st as i32,
        }
    }))
    .unwrap_or(MiaoCodecStatus::DecodeError as i32)
}

/// 单次流式宿主托管编码（ABI v2）：编码一次并通过 `out_sink->write_fn` 将字节写入宿主。
///
/// # Safety
/// 调用方必须确保 `rgba_ptr`（`rgba_len` 字节）、`params` 与 `out_sink` 有效可读，
/// 且 `out_sink->write_fn` 在当前调用期间可安全多次回调。
#[no_mangle]
pub unsafe extern "C" fn miaopic_codec_encode_into(
    rgba_ptr: *const u8,
    rgba_len: usize,
    params: *const MiaoCodecEncodeParams,
    out_sink: *const MiaoCodecOutputSink,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if rgba_ptr.is_null() || params.is_null() || out_sink.is_null() {
            return MiaoCodecStatus::InvalidArg as i32;
        }
        let p = &*params;
        if (p.struct_size as usize) < std::mem::size_of::<MiaoCodecEncodeParams>() {
            return MiaoCodecStatus::InvalidArg as i32;
        }
        if read_ext(p.format_ext_utf8) != "tga" {
            return MiaoCodecStatus::Unsupported as i32;
        }
        let Some(pixel_bytes) = (p.width as usize)
            .checked_mul(p.height as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            return MiaoCodecStatus::InvalidArg as i32;
        };
        if p.width == 0
            || p.height == 0
            || p.width > u16::MAX as u32
            || p.height > u16::MAX as u32
            || rgba_len < pixel_bytes
        {
            return MiaoCodecStatus::InvalidArg as i32;
        }
        let rgba = slice::from_raw_parts(rgba_ptr, pixel_bytes);
        let sink = &*out_sink;
        match tga::encode_tga_to_sink(rgba, p.width, p.height, |chunk| {
            let rc = (sink.write_fn)(sink.ctx, chunk.as_ptr(), chunk.len());
            if rc == MiaoCodecStatus::Ok as i32 {
                Ok(())
            } else {
                Err(MiaoCodecStatus::from_i32(rc))
            }
        }) {
            Ok(()) => MiaoCodecStatus::Ok as i32,
            Err(st) => st as i32,
        }
    }))
    .unwrap_or(MiaoCodecStatus::EncodeError as i32)
}

unsafe fn read_ext(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr)
        .to_string_lossy()
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
}
