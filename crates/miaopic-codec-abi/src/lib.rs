//! MiaoPic L3 动态编解码插件稳定 C ABI（v2）。
//!
//! ## 核心安全契约（对应架构文档 §2.3）
//! 1. **宿主统一分配内存**：严禁插件返回自行 `malloc`/CRT 分配的堆指针给宿主释放，避免
//!    Windows 多 CRT 堆跨模块释放崩溃。解码采用两步接口：`miaopic_codec_probe` 汇报所需
//!    像素/ICC 缓冲字节数，宿主校验尺寸与字节预算并分配 `Vec<u8>` 后再调
//!    `miaopic_codec_decode_into` 填充；编码与无损重打包采用 ABI v2 单次流式回调
//!    `MiaoCodecOutputSink`，由插件编码一次并逐块写入宿主 `Vec<u8>`（消除两次重编码）。
//! 2. **进程生命周期常驻**：`libjxl`/`SVT-AV1` 等多线程编解码库持有内部线程池与 TLS，
//!    宿主首次按需加载后永不调用 `FreeLibrary`/`dlclose`，规避卸载死锁与异步 `QImage` UAF。
//! 3. **GPL-3.0 运行期许可证门禁**：插件必须通过 `spdx_license` 如实声明 SPDX 许可证；
//!    宿主加载前自动拒绝 `AGPL-*`、`GPL-2.0-only`、`SSPL-*` 与专有许可证。

use std::ffi::{c_char, c_void};

/// L3 动态插件 ABI v2 版本号（单次流式输出回调 + 编码背景色字段）。
pub const MIAOPIC_CODEC_ABI_V2: u32 = 2;
/// 当前宿主与插件共同约定的 L3 动态插件 ABI 版本号。
pub const MIAOPIC_CODEC_ABI_CURRENT: u32 = MIAOPIC_CODEC_ABI_V2;

/// 插件导出符号名常量（供宿主 `libloading` 与插件 `#[no_mangle]` 共用）。
pub const SYM_PLUGIN_INFO: &[u8] = b"miaopic_codec_plugin_info\0";
pub const SYM_PROBE: &[u8] = b"miaopic_codec_probe\0";
pub const SYM_DECODE_INTO: &[u8] = b"miaopic_codec_decode_into\0";
pub const SYM_ENCODE_INTO: &[u8] = b"miaopic_codec_encode_into\0";
pub const SYM_TRANSCODE_INTO: &[u8] = b"miaopic_codec_transcode_into\0";

/// L3 插件能力标志位（`MiaoCodecPluginInfo.caps_flags`）。
pub mod caps {
    /// 支持解码为直通 Alpha `RGBA8`。
    pub const DECODE_RGBA8: u64 = 1 << 0;
    /// 支持解码为线性浮点 `RGBA16F` / `RGBA32F`。
    pub const DECODE_HDR_LINEAR: u64 = 1 << 1;
    /// 支持常规 8-bit 编码输出（如 WebP 有损、mozjpeg、JXL）。
    pub const ENCODE_RGBA8: u64 = 1 << 2;
    /// 支持 AVIF YUV 4:2:0 极速编码（如 `SVT-AV1`）。
    pub const ENCODE_AVIF_420: u64 = 1 << 3;
    /// 支持 AVIF YUV 4:4:4 无色度抽样锐利文字编码（如 `rav1e` / `libaom`）。
    pub const ENCODE_AVIF_444: u64 = 1 << 4;
    /// 支持 JPEG ⇄ JXL 无损逐字节可逆重打包（如 `libjxl`）。
    pub const TRANSCODE_JPEG_JXL: u64 = 1 << 5;
    /// 支持高精印刷 CMYK/专色 PDF/AI 光栅化（如裁剪版 `PDFium`）。
    pub const PDF_HIGH_PRECISION: u64 = 1 << 6;
    /// 支持 16-bit 线性相机 RAW 原片显影（如 `rawler`）。
    pub const RAW_LINEAR_16BIT: u64 = 1 << 7;
    /// 支持独立可选 HEIF/HEIC 软解扩展（如 `libheif` + `libde265`）。
    pub const HEIF_DECODE: u64 = 1 << 8;
}

/// C ABI 返回状态码。
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiaoCodecStatus {
    Ok = 0,
    Unsupported = 1,
    InvalidArg = 2,
    BufferTooSmall = 3,
    DecodeError = 4,
    EncodeError = 5,
    LicenseRejected = 6,
}

impl MiaoCodecStatus {
    #[inline]
    pub fn from_i32(code: i32) -> Self {
        match code {
            0 => Self::Ok,
            1 => Self::Unsupported,
            2 => Self::InvalidArg,
            3 => Self::BufferTooSmall,
            4 => Self::DecodeError,
            5 => Self::EncodeError,
            6 => Self::LicenseRejected,
            _ => Self::DecodeError,
        }
    }
}

/// 解码输出像素格式。
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiaoCodecPixelFormat {
    /// 直通 Alpha 8-bit 交错 RGBA（4 bytes/px）。
    Rgba8 = 0,
    /// 线性 IEEE 754 half-float RGBA（8 bytes/px，小端 `u16` 位表示）。
    Rgba16F = 1,
    /// 线性 IEEE 754 f32 RGBA（16 bytes/px）。
    Rgba32F = 2,
}

impl MiaoCodecPixelFormat {
    #[inline]
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 => 4,
            Self::Rgba16F => 8,
            Self::Rgba32F => 16,
        }
    }
}

/// 解码输出像素色彩空间标记。
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiaoCodecColorSpace {
    Srgb8 = 0,
    LinearScRgb = 1,
    LinearDisplayP3 = 2,
    Cmyk8 = 3,
}

/// HDR 类型标记（与 `miaopic_core::media::hdr::HdrKind` 对齐）。
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiaoCodecHdrKind {
    None = 0,
    SceneLinear = 1,
    DisplayPq = 2,
    DisplayHlg = 3,
    GainMap = 4,
}

/// L3 插件静态元数据（所有字符串指针指向插件 `.rodata` 静态空终止 UTF-8 字符串，不可释放）。
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MiaoCodecPluginInfo {
    pub abi_version: u32,
    pub struct_size: u32,
    pub name: *const c_char,
    pub version: *const c_char,
    pub spdx_license: *const c_char,
    /// 逗号分隔的小写解码扩展名，例如 `"avif,jxl"`。
    pub decode_exts_csv: *const c_char,
    /// 逗号分隔的小写编码扩展名，例如 `"avif,jxl,webp"`。
    pub encode_exts_csv: *const c_char,
    /// 能力位组合（见 [`caps`]）。
    pub caps_flags: u64,
}

/// 第一步 `miaopic_codec_probe` 的输出元信息与宿主所需缓冲大小。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct MiaoCodecProbeInfo {
    pub width: u32,
    pub height: u32,
    pub natural_width: u32,
    pub natural_height: u32,
    pub pixel_format: u32,
    pub color_space: u32,
    pub hdr_kind: u32,
    pub bit_depth: u8,
    pub has_alpha: u8,
    pub _reserved: [u8; 2],
    pub max_nits: f32,
    pub required_pixel_bytes: usize,
    pub required_icc_bytes: usize,
}

/// 宿主提供的单次流式输出写入回调（ABI v2）。
///
/// 插件在单次编码/无损转码期间可多次调用 `write_fn(ctx, data, len)` 将字节流追加到
/// 宿主拥有的 `Vec<u8>` 中，彻底避免二次编码与跨 CRT 堆释放。
/// 返回 `MiaoCodecStatus::Ok as i32`（`0`）表示写入成功；返回非零状态码表示宿主拒收或预算溢出，
/// 插件必须立即中止并返回该状态码。
pub type HostWriteOutputFn =
    unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize) -> i32;

/// 宿主单次流式输出接收器（ABI v2）。
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MiaoCodecOutputSink {
    pub ctx: *mut c_void,
    pub write_fn: HostWriteOutputFn,
}

/// L3 编码参数（传给可选的 `miaopic_codec_encode_into`，ABI v2）。
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MiaoCodecEncodeParams {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub quality: u8,
    pub lossless: u8,
    /// 为 1 时指示 AVIF 等编码器切换至 YUV 4:4:4 通道，避免细小红字/UI 图标渗色发虚。
    pub chroma_444: u8,
    /// 为 1 时表示 `bg_rgb` 有效，JPEG 等不透明格式编码器应按该背景色扁平化透明像素。
    pub has_bg_rgb: u8,
    /// 不透明格式（如 JPEG）的背景扁平化 RGB 值（仅 `has_bg_rgb != 0` 时有效）。
    pub bg_rgb: [u8; 3],
    pub _reserved: [u8; 5],
    pub format_ext_utf8: *const c_char,
    pub icc_ptr: *const u8,
    pub icc_len: usize,
}

/// C 函数指针类型别名（供宿主 `libloading::Symbol` 强类型绑定）。
pub type PluginInfoFn = unsafe extern "C" fn() -> MiaoCodecPluginInfo;

pub type PluginProbeFn = unsafe extern "C" fn(
    src_ptr: *const u8,
    src_len: usize,
    ext_utf8: *const c_char,
    max_edge: u32,
    out_probe: *mut MiaoCodecProbeInfo,
) -> i32;

pub type PluginDecodeIntoFn = unsafe extern "C" fn(
    src_ptr: *const u8,
    src_len: usize,
    ext_utf8: *const c_char,
    max_edge: u32,
    dst_pixels: *mut u8,
    dst_pixels_cap: usize,
    dst_icc: *mut u8,
    dst_icc_cap: usize,
    out_written_icc: *mut usize,
) -> i32;

/// 可选单次流式编码接口（ABI v2）：插件仅编码一次，并通过 `out_sink->write_fn` 将字节写入宿主。
pub type PluginEncodeIntoFn = unsafe extern "C" fn(
    rgba_ptr: *const u8,
    rgba_len: usize,
    params: *const MiaoCodecEncodeParams,
    out_sink: *const MiaoCodecOutputSink,
) -> i32;

/// 可选单次流式无损转码接口（ABI v2，如 `libjxl` 的 JPEG ⇄ JXL 无损重打包）。
pub type PluginTranscodeIntoFn = unsafe extern "C" fn(
    src_ptr: *const u8,
    src_len: usize,
    src_ext_utf8: *const c_char,
    dst_ext_utf8: *const c_char,
    out_sink: *const MiaoCodecOutputSink,
) -> i32;

/// 校验 SPDX 许可证字符串是否满足 MiaoPic GPL-3.0 内存级加载合规门禁。
pub fn is_gpl3_compatible_spdx(spdx: &str) -> bool {
    let trimmed = spdx.trim();
    if trimmed.is_empty() {
        return false;
    }
    let upper = trimmed.to_ascii_uppercase();
    for forbidden in ["AGPL", "GPL-2.0-ONLY", "SSPL", "BSL-1.1", "PROPRIETARY", "UNKNOWN"] {
        if upper.contains(forbidden) {
            return false;
        }
    }
    const ALLOWED_TOKENS: &[&str] = &[
        "GPL-3.0-ONLY",
        "GPL-3.0-OR-LATER",
        "GPL-3.0",
        "LGPL-3.0-ONLY",
        "LGPL-3.0-OR-LATER",
        "LGPL-2.1-ONLY",
        "LGPL-2.1-OR-LATER",
        "GPL-2.0-OR-LATER",
        "APACHE-2.0",
        "MIT",
        "BSD-2-CLAUSE",
        "BSD-3-CLAUSE",
        "BSD-3-CLAUSE-CLEAR",
        "ISC",
        "IJG",
        "ZLIB",
        "MPL-2.0",
        "CC0-1.0",
        "UNICODE-3.0",
    ];
    let mut saw_token = false;
    for raw in upper.split(|c: char| c.is_whitespace() || c == '(' || c == ')') {
        if raw.is_empty() || matches!(raw, "AND" | "OR" | "WITH") {
            continue;
        }
        saw_token = true;
        if !ALLOWED_TOKENS.contains(&raw) {
            return false;
        }
    }
    saw_token
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spdx_gate_accepts_gpl3_compatible_and_rejects_agpl_or_gpl2_only() {
        assert!(is_gpl3_compatible_spdx("BSD-2-Clause"));
        assert!(is_gpl3_compatible_spdx("BSD-3-Clause-Clear"));
        assert!(is_gpl3_compatible_spdx("LGPL-2.1-only"));
        assert!(is_gpl3_compatible_spdx("LGPL-3.0-or-later"));
        assert!(is_gpl3_compatible_spdx("(MIT OR Apache-2.0) AND IJG"));
        assert!(!is_gpl3_compatible_spdx("AGPL-3.0-only"));
        assert!(!is_gpl3_compatible_spdx("AGPL-3.0-or-later"));
        assert!(!is_gpl3_compatible_spdx("GPL-2.0-only"));
        assert!(!is_gpl3_compatible_spdx("Proprietary"));
        assert!(!is_gpl3_compatible_spdx(""));
    }

    #[test]
    fn abi_v2_version_and_encode_params_layout() {
        assert_eq!(MIAOPIC_CODEC_ABI_V2, 2);
        assert_eq!(MIAOPIC_CODEC_ABI_CURRENT, 2);
        assert_eq!(
            std::mem::size_of::<MiaoCodecEncodeParams>(),
            24 + 3 * std::mem::size_of::<usize>()
        );
        assert_eq!(
            std::mem::size_of::<MiaoCodecOutputSink>(),
            2 * std::mem::size_of::<usize>()
        );
    }
}
