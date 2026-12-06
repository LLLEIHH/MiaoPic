//! 纯 Rust JPEG XR (`.jxr` / `.wdp` / `.hdp`, ISO/IEC 29199-2) 容器解析与 HDR 解码器。
//!
//! 职责拆分：
//! - 本模块（跨平台纯 Rust）：解析 ISO/IEC 29199-2 Annex A IFD 容器（`49 49 BC 01`）、
//!   25+ 种 `PKPixelFormat` GUID、尺寸、方向、内嵌 ICC、`WMPHOTO\0` 码流头，
//!   并将 Windows scRGB（`1.0` = 80 nits）精确归一化至 MiaoPic 统一线性 scRGB（`1.0` = 203 nits）。
//! - [`wic`]（纯 Rust COM 调用系统内置 `windowscodecs.dll`，零 C/C++ 依赖、零 ImageMagick）：
//!   完成 ITU-T T.832 全特性码流解码（空间/频域模式、8/10/16/16S/16F/32F/RGBE/CMYK、Alpha 平面）。

#[cfg(windows)]
mod wic;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::DecodedImage;

use super::math::{pack_rgba16f, srgb_to_linear, SDR_REF_WHITE_NITS};
use super::{HdrKind, HdrLinearImage, HdrMetadata, ToneMapOperator};

/// Windows scRGB 规范（IEC 61966-2-2 / WDDM）规定 `1.0 = 80 nits`。
const WINDOWS_SCRGB_WHITE_NITS: f32 = 80.0;
/// 将 Windows scRGB（80 nits = 1.0）归一化至 MiaoPic BT.2408 scRGB（203 nits = 1.0）。
const WINDOWS_SCRGB_TO_BT2408: f32 = WINDOWS_SCRGB_WHITE_NITS / SDR_REF_WHITE_NITS;

/// JPEG XR 像素格式分类（源自 IFD `0xBC01` 16 字节 `PKPixelFormat` GUID）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JxrPixelFormat {
    SdrRgb8 { has_alpha: bool },
    SdrRgb16 { has_alpha: bool },
    SdrGray8,
    SdrGray16,
    Rgb101010,
    Cmyk { bit_depth: u8 },
    ScRgbHalfFloat { has_alpha: bool },
    ScRgbFloat32 { has_alpha: bool },
    ScRgbFixedPoint { bit_depth: u8, has_alpha: bool },
    GrayHalfFloat,
    GrayFloat32,
    GrayFixedPoint,
    RadianceRgbe,
    Unknown,
}

impl JxrPixelFormat {
    pub fn is_hdr_linear(self) -> bool {
        matches!(
            self,
            Self::ScRgbHalfFloat { .. }
                | Self::ScRgbFloat32 { .. }
                | Self::ScRgbFixedPoint { .. }
                | Self::GrayHalfFloat
                | Self::GrayFloat32
                | Self::GrayFixedPoint
                | Self::RadianceRgbe
        )
    }

    pub fn is_windows_80nit_scrgb(self) -> bool {
        matches!(
            self,
            Self::ScRgbHalfFloat { .. }
                | Self::ScRgbFloat32 { .. }
                | Self::ScRgbFixedPoint { .. }
                | Self::GrayHalfFloat
                | Self::GrayFloat32
                | Self::GrayFixedPoint
        )
    }

    pub fn bit_depth(self) -> u8 {
        match self {
            Self::SdrRgb8 { .. } | Self::SdrGray8 => 8,
            Self::Rgb101010 => 10,
            Self::SdrRgb16 { .. }
            | Self::SdrGray16
            | Self::ScRgbHalfFloat { .. }
            | Self::GrayHalfFloat
            | Self::GrayFixedPoint => 16,
            Self::ScRgbFixedPoint { bit_depth, .. } | Self::Cmyk { bit_depth } => bit_depth,
            Self::ScRgbFloat32 { .. } | Self::GrayFloat32 | Self::RadianceRgbe => 32,
            Self::Unknown => 8,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SdrRgb8 { .. } => "JXR sRGB 8-bit",
            Self::SdrRgb16 { .. } => "JXR RGB 16-bit",
            Self::SdrGray8 => "JXR Gray 8-bit",
            Self::SdrGray16 => "JXR Gray 16-bit",
            Self::Rgb101010 => "JXR 10-bit RGB",
            Self::Cmyk { .. } => "JXR CMYK",
            Self::ScRgbHalfFloat { .. } => "JXR scRGB HalfFloat",
            Self::ScRgbFloat32 { .. } => "JXR scRGB Float32",
            Self::ScRgbFixedPoint { .. } => "JXR scRGB FixedPoint",
            Self::GrayHalfFloat => "JXR Gray HalfFloat",
            Self::GrayFloat32 => "JXR Gray Float32",
            Self::GrayFixedPoint => "JXR Gray FixedPoint",
            Self::RadianceRgbe => "JXR RGBE HDR",
            Self::Unknown => "JXR",
        }
    }
}

/// 纯 Rust 解析出的 JPEG XR 容器与码流头信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JxrHeaderInfo {
    pub width: u32,
    pub height: u32,
    pub pixel_format: JxrPixelFormat,
    pub orientation: u32,
    pub image_offset: u32,
    pub image_byte_count: u32,
    pub alpha_offset: Option<u32>,
    pub alpha_byte_count: Option<u32>,
    pub has_wmphoto_codestream: bool,
    pub icc_hdr_kind: HdrKind,
}

/// 匹配标准 ISO/IEC 29199-2 Annex A `PKPixelFormat` 16 字节 GUID（前缀均为 `24 C3 DD 6F 03 4E FE 4B B1 85 3D 77 76 8D C9 xx`）。
pub fn classify_pixel_format_guid(guid: &[u8; 16]) -> JxrPixelFormat {
    const PREFIX: [u8; 15] = [
        0x24, 0xC3, 0xDD, 0x6F, 0x03, 0x4E, 0xFE, 0x4B, 0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9,
    ];
    if guid[..15] != PREFIX {
        return JxrPixelFormat::Unknown;
    }
    match guid[15] {
        // 8-bit sRGB / Gray
        0x08 => JxrPixelFormat::SdrGray8,
        0x0C..=0x0E => JxrPixelFormat::SdrRgb8 { has_alpha: false },
        0x0F | 0x10 => JxrPixelFormat::SdrRgb8 { has_alpha: true },
        // 16-bit integer
        0x0B => JxrPixelFormat::SdrGray16,
        0x15 => JxrPixelFormat::SdrRgb16 { has_alpha: false },
        0x16 | 0x17 => JxrPixelFormat::SdrRgb16 { has_alpha: true },
        // 16-bit signed FixedPoint (scRGB)
        0x13 => JxrPixelFormat::GrayFixedPoint,
        0x12 => JxrPixelFormat::ScRgbFixedPoint { bit_depth: 16, has_alpha: false },
        0x1D | 0x40 => JxrPixelFormat::ScRgbFixedPoint { bit_depth: 16, has_alpha: true },
        // 32-bit signed FixedPoint (scRGB)
        0x18 => JxrPixelFormat::ScRgbFixedPoint { bit_depth: 32, has_alpha: false },
        0x1E => JxrPixelFormat::ScRgbFixedPoint { bit_depth: 32, has_alpha: true },
        // 16-bit IEEE HalfFloat (Windows Game Bar / HDR screenshot)
        0x3E => JxrPixelFormat::GrayHalfFloat,
        0x3B | 0x42 => JxrPixelFormat::ScRgbHalfFloat { has_alpha: false },
        0x3A | 0x3F => JxrPixelFormat::ScRgbHalfFloat { has_alpha: true },
        // 32-bit IEEE Float (Windows HDR screenshot / WmpBitmapEncoder Rgba128Float)
        0x11 => JxrPixelFormat::GrayFloat32,
        0x1B | 0x41 => JxrPixelFormat::ScRgbFloat32 { has_alpha: false },
        0x19 | 0x1A => JxrPixelFormat::ScRgbFloat32 { has_alpha: true },
        // 10-bit RGB & Radiance RGBE
        0x14 | 0x35 => JxrPixelFormat::Rgb101010,
        0x3D => JxrPixelFormat::RadianceRgbe,
        // CMYK
        0x1C | 0x2C => JxrPixelFormat::Cmyk { bit_depth: 8 },
        0x1F | 0x2D => JxrPixelFormat::Cmyk { bit_depth: 16 },
        _ => JxrPixelFormat::Unknown,
    }
}

/// 纯 Rust 解析 JPEG XR IFD 容器与 `WMPHOTO\0` 码流头（< 0.1ms，零内存解码）。
pub fn parse_jxr_header(bytes: &[u8]) -> MiaoResult<JxrHeaderInfo> {
    if bytes.len() < 12 || !bytes.starts_with(&[0x49, 0x49, 0xBC, 0x01]) {
        return Err(MiaoError::DecodeFailed("非法 JPEG XR 文件头（缺少 II\\xBC\\x01 签名）".into()));
    }
    let ifd_off = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if ifd_off + 2 > bytes.len() {
        return Err(MiaoError::DecodeFailed("JPEG XR IFD 偏移越界".into()));
    }
    let entry_count = u16::from_le_bytes(bytes[ifd_off..ifd_off + 2].try_into().unwrap()) as usize;
    let entries_start = ifd_off + 2;
    if entries_start + entry_count * 12 > bytes.len() {
        return Err(MiaoError::DecodeFailed("JPEG XR IFD 表项截断".into()));
    }

    let mut width = 0u32;
    let mut height = 0u32;
    let mut pixel_format = JxrPixelFormat::Unknown;
    let mut orientation = 0u32;
    let mut image_offset = 0u32;
    let mut image_byte_count = 0u32;
    let mut alpha_offset = None;
    let mut alpha_byte_count = None;
    let mut icc_hdr_kind = HdrKind::None;

    for i in 0..entry_count {
        let base = entries_start + i * 12;
        let tag = u16::from_le_bytes(bytes[base..base + 2].try_into().unwrap());
        let ty = u16::from_le_bytes(bytes[base + 2..base + 4].try_into().unwrap());
        let count = u32::from_le_bytes(bytes[base + 4..base + 8].try_into().unwrap());
        let val = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().unwrap());
        let scalar = read_ifd_scalar(ty, val);

        match tag {
            0xBC01 if count == 16 => {
                let off = val as usize;
                if off + 16 <= bytes.len() {
                    let guid: [u8; 16] = bytes[off..off + 16].try_into().unwrap();
                    pixel_format = classify_pixel_format_guid(&guid);
                }
            }
            0xBC02 => orientation = scalar,
            0xBC80 => width = scalar,
            0xBC81 => height = scalar,
            0xBCC0 => image_offset = scalar,
            0xBCC1 => image_byte_count = scalar,
            0xBCC2 => alpha_offset = Some(scalar),
            0xBCC3 => alpha_byte_count = Some(scalar),
            0x8773 if count > 0 => {
                let off = val as usize;
                let end = off.saturating_add(count as usize).min(bytes.len());
                if off < end {
                    icc_hdr_kind = detect_hdr_from_icc(&bytes[off..end]);
                }
            }
            _ => {}
        }
    }

    let img_off = image_offset as usize;
    let has_wmphoto = img_off + 16 <= bytes.len() && &bytes[img_off..img_off + 8] == b"WMPHOTO\0";

    // 若 IFD 未写尺寸，回退从 WMPHOTO\0 码流头读取宽高
    if (width == 0 || height == 0) && has_wmphoto {
        if let Some((cw, ch)) = parse_wmphoto_dimensions(&bytes[img_off..]) {
            if width == 0 {
                width = cw;
            }
            if height == 0 {
                height = ch;
            }
        }
    }

    if width == 0 || height == 0 {
        return Err(MiaoError::DecodeFailed("JPEG XR 头部未包含有效图像尺寸".into()));
    }

    Ok(JxrHeaderInfo {
        width,
        height,
        pixel_format,
        orientation,
        image_offset,
        image_byte_count,
        alpha_offset,
        alpha_byte_count,
        has_wmphoto_codestream: has_wmphoto,
        icc_hdr_kind,
    })
}

fn read_ifd_scalar(ty: u16, raw_val: u32) -> u32 {
    match ty {
        1 => raw_val & 0xFF,       // BYTE
        3 => raw_val & 0xFFFF,     // SHORT
        _ => raw_val,              // LONG / etc.
    }
}

/// 解析 `WMPHOTO\0` 码流头里的宽/高字段（ISO/IEC 29199-2 Clause 8.3.2）。
fn parse_wmphoto_dimensions(stream: &[u8]) -> Option<(u32, u32)> {
    if stream.len() < 16 || &stream[..8] != b"WMPHOTO\0" {
        return None;
    }
    // Byte 8: VERSION_INFO(4) | HARD_TILING(1) | RESERVED_B(3)
    // Byte 9: TILING(1) | BITSTREAM_FORMAT(1) | ORIENTATION(3) | INDEX_TABLE(1) | OVERLAP(2)
    // Byte 10: SHORT_HEADER(1) | LONG_WORD(1) | WINDOWING(1) | TRIM_FLEX(1) | ...
    let short_header = (stream[10] & 0x80) != 0;
    if short_header {
        let w = u16::from_be_bytes([stream[12], stream[13]]) as u32 + 1;
        let h = u16::from_be_bytes([stream[14], stream[15]]) as u32 + 1;
        Some((w, h))
    } else if stream.len() >= 20 {
        let w = u32::from_be_bytes(stream[12..16].try_into().ok()?) + 1;
        let h = u32::from_be_bytes(stream[16..20].try_into().ok()?) + 1;
        Some((w, h))
    } else {
        None
    }
}

fn detect_hdr_from_icc(icc: &[u8]) -> HdrKind {
    if let Some(cicp) = super::detect_hdr_from_icc_profile(icc) {
        return match cicp.transfer {
            super::math::TransferFunction::Pq => HdrKind::DisplayPQ,
            super::math::TransferFunction::Hlg => HdrKind::DisplayHLG,
            super::math::TransferFunction::Linear => HdrKind::SceneLinear,
            _ => HdrKind::None,
        };
    }
    if let Some(desc) = super::extract_icc_description_ascii(icc) {
        if desc.to_ascii_lowercase().contains("scrgb") {
            return HdrKind::SceneLinear;
        }
    }
    HdrKind::None
}

/// 轻量探测 JPEG XR 是否为 HDR（入库写 `assets.hdr_type` / `icc_profile`）。
pub fn probe_jxr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    let info = parse_jxr_header(bytes).ok()?;
    let kind = if info.pixel_format.is_hdr_linear() {
        HdrKind::SceneLinear
    } else if info.icc_hdr_kind.is_hdr() {
        info.icc_hdr_kind
    } else {
        HdrKind::None
    };

    if !kind.is_hdr() {
        return None;
    }

    Some(HdrMetadata {
        kind,
        bit_depth: info.pixel_format.bit_depth(),
        profile_label: info.pixel_format.label().to_string(),
        max_nits: 1000.0,
    })
}

/// 解码 JPEG XR 为线性 scRGB `RGBA16F`（保留 `> 1.0` 高光与广色域负值）。
pub fn decode_jxr_hdr(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let info = parse_jxr_header(bytes)?;

    #[cfg(windows)]
    {
        let (w, h, rgba_f32) = wic::decode_jxr_rgba_f32(bytes)?;
        let pixel_count = (w as usize)
            .checked_mul(h as usize)
            .ok_or_else(|| MiaoError::DecodeFailed("JXR 图像尺寸溢出".into()))?;
        if rgba_f32.len() < pixel_count * 4 {
            return Err(MiaoError::DecodeFailed("JXR 浮点像素缓冲长度不足".into()));
        }

        let is_80nit_scrgb = info.pixel_format.is_windows_80nit_scrgb();
        let is_hdr = info.pixel_format.is_hdr_linear() || info.icc_hdr_kind.is_hdr();
        let scale = if is_80nit_scrgb {
            WINDOWS_SCRGB_TO_BT2408
        } else {
            1.0
        };

        let mut normalized = Vec::with_capacity(pixel_count * 4);
        let mut peak_val = 1.0_f32;

        for px in rgba_f32.chunks_exact(4).take(pixel_count) {
            let r = px[0] * scale;
            let g = px[1] * scale;
            let b = px[2] * scale;
            let a = px[3].clamp(0.0, 1.0);
            if r.is_finite() && g.is_finite() && b.is_finite() {
                peak_val = peak_val.max(r).max(g).max(b);
            }
            normalized.extend_from_slice(&[r, g, b, a]);
        }
        let rgba16f = pack_rgba16f(&normalized);

        let kind = if is_hdr {
            if info.icc_hdr_kind.is_hdr() && !info.pixel_format.is_hdr_linear() {
                info.icc_hdr_kind
            } else {
                HdrKind::SceneLinear
            }
        } else if peak_val > 1.05 {
            HdrKind::SceneLinear
        } else {
            HdrKind::None
        };

        let max_nits = if kind.is_hdr() {
            (peak_val * SDR_REF_WHITE_NITS).clamp(400.0, 10_000.0)
        } else {
            SDR_REF_WHITE_NITS
        };

        Ok(HdrLinearImage {
            width: w,
            height: h,
            kind,
            rgba16f,
            bit_depth: info.pixel_format.bit_depth(),
            max_nits,
            profile_label: info.pixel_format.label().to_string(),
        })
    }

    #[cfg(not(windows))]
    {
        let _ = info;
        Err(MiaoError::UnsupportedFormat(
            "当前平台暂不支持 JPEG XR (.jxr) 码流解码".into(),
        ))
    }
}

/// 解码 JPEG XR 为 8-bit sRGB `DecodedImage`（HDR 走 AgX/BT.2390 色调映射，SDR 直出 sRGB）。
pub fn decode_jxr_srgb(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    let info = parse_jxr_header(bytes)?;
    if info.pixel_format.is_hdr_linear() || info.icc_hdr_kind.is_hdr() {
        let hdr_img = decode_jxr_hdr(bytes)?;
        return hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0);
    }

    #[cfg(windows)]
    {
        let (w, h, rgba) = wic::decode_jxr_rgba8(bytes)?;
        DecodedImage::new(w, h, rgba)
    }

    #[cfg(not(windows))]
    {
        let _ = srgb_to_linear(0.0);
        Err(MiaoError::UnsupportedFormat(
            "当前平台暂不支持 JPEG XR (.jxr) 码流解码".into(),
        ))
    }
}

/// 辅助函数：将 SDR RGBA8 转为线性 scRGB（测试或回退用）。
#[allow(dead_code)]
pub(crate) fn srgb_bytes_to_linear_scrgb(w: u32, h: u32, rgba: &[u8]) -> Vec<u16> {
    let mut linear = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in rgba.chunks_exact(4) {
        let r = srgb_to_linear(f32::from(px[0]) / 255.0);
        let g = srgb_to_linear(f32::from(px[1]) / 255.0);
        let b = srgb_to_linear(f32::from(px[2]) / 255.0);
        let a = f32::from(px[3]) / 255.0;
        linear.extend_from_slice(&[r, g, b, a]);
    }
    pack_rgba16f(&linear)
}

#[cfg(test)]
#[path = "jxr_tests.rs"]
mod tests;
