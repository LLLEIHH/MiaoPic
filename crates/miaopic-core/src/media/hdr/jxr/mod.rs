//! 纯 Rust JPEG XR (`.jxr` / `.wdp` / `.hdp`, ISO/IEC 29199-2) 容器解析与 HDR 解码器。

#[cfg(windows)]
pub(super) mod wic;

use half::f16;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::DecodedImage;

#[cfg(windows)]
use super::math::write_f16_rgba;
use super::math::{Cicp, SDR_REF_WHITE_NITS};
use super::{HdrKind, HdrLinearImage, HdrMetadata, ToneMapOperator};

const WINDOWS_SCRGB_WHITE_NITS: f32 = 80.0;
/// 将 Windows scRGB（80 nits = 1.0）归一化至 MiaoPic BT.2408 scRGB（203 nits = 1.0）。
const WINDOWS_SCRGB_TO_BT2408: f32 = WINDOWS_SCRGB_WHITE_NITS / SDR_REF_WHITE_NITS;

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

    pub fn is_hdr_linear(self) -> bool {
        self.is_windows_80nit_scrgb() || matches!(self, Self::RadianceRgbe)
    }

    pub fn bit_depth(self) -> u8 {
        match self {
            Self::SdrRgb8 { .. } | Self::SdrGray8 | Self::Unknown => 8,
            Self::Rgb101010 => 10,
            Self::SdrRgb16 { .. }
            | Self::SdrGray16
            | Self::ScRgbHalfFloat { .. }
            | Self::GrayHalfFloat
            | Self::GrayFixedPoint => 16,
            Self::ScRgbFixedPoint { bit_depth, .. } | Self::Cmyk { bit_depth } => bit_depth,
            Self::ScRgbFloat32 { .. } | Self::GrayFloat32 | Self::RadianceRgbe => 32,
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
    pub icc_cicp: Option<Cicp>,
}

/// 匹配 ISO/IEC 29199-2 Annex A `PKPixelFormat` 16 字节 GUID。
pub fn classify_pixel_format_guid(guid: &[u8; 16]) -> JxrPixelFormat {
    const PREFIX: [u8; 15] = [
        0x24, 0xC3, 0xDD, 0x6F, 0x03, 0x4E, 0xFE, 0x4B, 0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9,
    ];
    if guid[..15] != PREFIX {
        return JxrPixelFormat::Unknown;
    }
    match guid[15] {
        0x08 => JxrPixelFormat::SdrGray8,
        0x0C..=0x0E => JxrPixelFormat::SdrRgb8 { has_alpha: false },
        0x0F | 0x10 => JxrPixelFormat::SdrRgb8 { has_alpha: true },
        0x0B => JxrPixelFormat::SdrGray16,
        0x15 => JxrPixelFormat::SdrRgb16 { has_alpha: false },
        0x16 | 0x17 => JxrPixelFormat::SdrRgb16 { has_alpha: true },
        0x13 => JxrPixelFormat::GrayFixedPoint,
        0x12 => JxrPixelFormat::ScRgbFixedPoint { bit_depth: 16, has_alpha: false },
        0x1D | 0x40 => JxrPixelFormat::ScRgbFixedPoint { bit_depth: 16, has_alpha: true },
        0x18 => JxrPixelFormat::ScRgbFixedPoint { bit_depth: 32, has_alpha: false },
        0x1E => JxrPixelFormat::ScRgbFixedPoint { bit_depth: 32, has_alpha: true },
        0x3E => JxrPixelFormat::GrayHalfFloat,
        0x3B | 0x42 => JxrPixelFormat::ScRgbHalfFloat { has_alpha: false },
        0x3A | 0x3F => JxrPixelFormat::ScRgbHalfFloat { has_alpha: true },
        0x11 => JxrPixelFormat::GrayFloat32,
        0x1B | 0x41 => JxrPixelFormat::ScRgbFloat32 { has_alpha: false },
        0x19 | 0x1A => JxrPixelFormat::ScRgbFloat32 { has_alpha: true },
        0x14 | 0x35 => JxrPixelFormat::Rgb101010,
        0x3D => JxrPixelFormat::RadianceRgbe,
        0x1C | 0x2C => JxrPixelFormat::Cmyk { bit_depth: 8 },
        0x1F | 0x2D => JxrPixelFormat::Cmyk { bit_depth: 16 },
        _ => JxrPixelFormat::Unknown,
    }
}

/// 纯 Rust 解析 JPEG XR IFD 容器与 `WMPHOTO\0` 码流头。
pub fn parse_jxr_header(bytes: &[u8]) -> MiaoResult<JxrHeaderInfo> {
    if bytes.len() < 12 || !bytes.starts_with(&[0x49, 0x49, 0xBC, 0x01]) {
        return Err(MiaoError::DecodeFailed("非法 JPEG XR 文件头（缺少 II\\xBC\\x01 签名）".into()));
    }
    let ifd_off = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let entries_start = ifd_off
        .checked_add(2)
        .filter(|&s| s <= bytes.len())
        .ok_or_else(|| MiaoError::DecodeFailed("JPEG XR IFD 偏移越界".into()))?;
    let entry_count = u16::from_le_bytes(bytes[ifd_off..entries_start].try_into().unwrap()) as usize;
    if entry_count.checked_mul(12).and_then(|n| entries_start.checked_add(n)).is_none_or(|e| e > bytes.len()) {
        return Err(MiaoError::DecodeFailed("JPEG XR IFD 表项截断".into()));
    }

    let (mut width, mut height, mut orientation, mut image_offset, mut image_byte_count) = (0, 0, 0, 0, 0);
    let (mut pixel_format, mut alpha_offset, mut alpha_byte_count, mut icc_hdr_kind, mut icc_cicp) =
        (JxrPixelFormat::Unknown, None, None, HdrKind::None, None);

    for i in 0..entry_count {
        let base = entries_start + i * 12;
        let tag = u16::from_le_bytes([bytes[base], bytes[base + 1]]);
        let ty = u16::from_le_bytes([bytes[base + 2], bytes[base + 3]]);
        let count = u32::from_le_bytes(bytes[base + 4..base + 8].try_into().unwrap());
        let val = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().unwrap());
        let scalar = match ty {
            1 => val & 0xFF,
            3 => val & 0xFFFF,
            _ => val,
        };
        match tag {
            0xBC01 if count == 16 => {
                if let Some(slice) = (val as usize).checked_add(16).and_then(|end| bytes.get(val as usize..end)) {
                    pixel_format = classify_pixel_format_guid(slice.try_into().unwrap());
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
                    let (kind, cicp) = detect_hdr_from_icc(&bytes[off..end]);
                    icc_hdr_kind = kind;
                    icc_cicp = cicp;
                }
            }
            _ => {}
        }
    }

    let img_off = image_offset as usize;
    let has_wmphoto = img_off
        .checked_add(16)
        .is_some_and(|end| end <= bytes.len() && &bytes[img_off..img_off + 8] == b"WMPHOTO\0");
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
        icc_cicp,
    })
}

fn parse_wmphoto_dimensions(stream: &[u8]) -> Option<(u32, u32)> {
    if stream.len() < 16 || &stream[..8] != b"WMPHOTO\0" {
        return None;
    }
    if (stream[10] & 0x80) != 0 {
        Some((
            u16::from_be_bytes([stream[12], stream[13]]) as u32 + 1,
            u16::from_be_bytes([stream[14], stream[15]]) as u32 + 1,
        ))
    } else if stream.len() >= 20 {
        Some((
            u32::from_be_bytes(stream[12..16].try_into().ok()?).checked_add(1)?,
            u32::from_be_bytes(stream[16..20].try_into().ok()?).checked_add(1)?,
        ))
    } else {
        None
    }
}

fn detect_hdr_from_icc(icc: &[u8]) -> (HdrKind, Option<Cicp>) {
    if let Some(cicp) = super::detect_hdr_from_icc_profile(icc) {
        return (HdrKind::from_transfer(cicp.transfer), Some(cicp));
    }
    if super::extract_icc_description_ascii(icc).is_some_and(|d| d.to_ascii_lowercase().contains("scrgb")) {
        return (HdrKind::SceneLinear, None);
    }
    (HdrKind::None, None)
}

/// 将 16-bit 整数 PQ/HLG 像素直接按 BT.2100 EOTF + 色域矩阵线性化为 BT.2408 scRGB `RGBA16F`，
/// 彻底绕过 Windows WIC 整数→浮点转换强制施加的 sRGB EOTF。
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn decode_pq_hlg_u16_to_scrgb(
    samples16: &[u16],
    w: u32,
    h: u32,
    cicp: Cicp,
) -> MiaoResult<(Vec<u16>, f32)> {
    let pixel_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| MiaoError::DecodeFailed("JXR 图像尺寸溢出".into()))?;
    if samples16.len() < pixel_count.saturating_mul(4) {
        return Err(MiaoError::DecodeFailed("JXR 16-bit 像素缓冲长度不足".into()));
    }
    let rgba16f = super::avif::rgba16_to_linear_scrgb(samples16, w, h, cicp);
    let peak_val = if pixel_count >= 65_536 {
        use rayon::prelude::*;
        rgba16f
            .par_chunks_exact(4)
            .map(|px| {
                let r = f16::from_bits(px[0]).to_f32();
                let g = f16::from_bits(px[1]).to_f32();
                let b = f16::from_bits(px[2]).to_f32();
                if r.is_finite() && g.is_finite() && b.is_finite() {
                    r.max(g).max(b).max(1.0_f32)
                } else {
                    1.0_f32
                }
            })
            .reduce(|| 1.0_f32, f32::max)
    } else {
        let mut peak = 1.0_f32;
        for px in rgba16f.chunks_exact(4) {
            let r = f16::from_bits(px[0]).to_f32();
            let g = f16::from_bits(px[1]).to_f32();
            let b = f16::from_bits(px[2]).to_f32();
            if r.is_finite() && g.is_finite() && b.is_finite() {
                peak = peak.max(r).max(g).max(b);
            }
        }
        peak
    };
    Ok((rgba16f, peak_val))
}

pub fn probe_jxr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    let info = parse_jxr_header(bytes).ok()?;
    let kind = if info.pixel_format.is_hdr_linear() {
        HdrKind::SceneLinear
    } else {
        info.icc_hdr_kind
    };
    kind.is_hdr().then(|| HdrMetadata {
        kind,
        bit_depth: info.pixel_format.bit_depth(),
        profile_label: info.pixel_format.label().to_string(),
        max_nits: 1000.0,
    })
}

/// 将 ISO/IEC 29199-2 `TRANSFORMATION` (0xBC02, 0..=7) 映射为标准 EXIF Orientation (1..=8)。
#[cfg(windows)]
fn jxr_orientation_to_exif(jxr_orient: u32) -> u16 {
    match jxr_orient {
        1 => 4, // Flip vertical
        2 => 2, // Flip horizontal
        3 => 3, // Rotate 180°
        4 => 6, // Rotate 90° CW
        5 => 7, // Rotate 90° CW + Flip vertical
        6 => 5, // Rotate 90° CW + Flip horizontal
        7 => 8, // Rotate 270° CW
        _ => 1,
    }
}

#[cfg(windows)]
fn jxr_needs_orient(w: u32, h: u32, info: &JxrHeaderInfo, exif_orient: u16) -> bool {
    // Windows WIC 内置 JPEG XR 编解码器默认已自动应用 TRANSFORMATION(0xBC02)；
    // 仅当 90°/270° 方向且非方形图输出尺寸未交换时才补做软件旋转，杜绝 180°/镜像/方形图二次翻转。
    if !matches!(exif_orient, 5..=8) {
        return false;
    }
    info.width > 0 && info.height > 0 && info.width != info.height && w == info.width && h == info.height
}

/// 解码 JPEG XR 为线性 scRGB `RGBA16F`（单遍缩放 + 打包，免除额外 `Vec<f32>` 复制）。
pub fn decode_jxr_hdr(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let info = parse_jxr_header(bytes)?;

    #[cfg(windows)]
    {
        // 16-bit 整数格式携带 PQ/HLG ICC 时，必须走 WIC `64bppRGBA` 保留原始非线性码值再套用 PQ/HLG EOTF，
        // 严禁走 `128bppRGBAFloat`（WIC 会强行施加 sRGB EOTF 破坏 PQ/HLG 亮度曲线）。
        let is_icc_pq_hlg_int = !info.pixel_format.is_hdr_linear()
            && matches!(info.icc_hdr_kind, HdrKind::DisplayPQ | HdrKind::DisplayHLG);

        let (w, h, rgba16f, peak_val, profile_label) = if is_icc_pq_hlg_int {
            let (w, h, samples16) = wic::decode_wic_rgba16(bytes)?;
            let cicp = info.icc_cicp.unwrap_or_else(|| {
                let tf = if info.icc_hdr_kind == HdrKind::DisplayHLG { 18 } else { 16 };
                Cicp::from_raw(9, tf, 0, true)
            });
            let (rgba16f, peak_val) = decode_pq_hlg_u16_to_scrgb(&samples16, w, h, cicp)?;
            let label = format!("{} ({})", info.pixel_format.label(), cicp.profile_label());
            (w, h, rgba16f, peak_val, label)
        } else {
            let (w, h, rgba_f32) = wic::decode_jxr_rgba_f32(bytes)?;
            let pixel_count = (w as usize)
                .checked_mul(h as usize)
                .ok_or_else(|| MiaoError::DecodeFailed("JXR 图像尺寸溢出".into()))?;
            if rgba_f32.len() < pixel_count * 4 {
                return Err(MiaoError::DecodeFailed("JXR 浮点像素缓冲长度不足".into()));
            }

            let scale = if info.pixel_format.is_windows_80nit_scrgb() { WINDOWS_SCRGB_TO_BT2408 } else { 1.0 };
            let mut rgba16f = vec![0u16; pixel_count * 4];
            let peak_val = if pixel_count >= 65_536 {
                use rayon::prelude::*;
                rgba16f
                    .par_chunks_exact_mut(4)
                    .zip(rgba_f32[..pixel_count * 4].par_chunks_exact(4))
                    .map(|(dst, src)| {
                        let rgb = [src[0] * scale, src[1] * scale, src[2] * scale];
                        write_f16_rgba(dst, rgb, src[3]);
                        if rgb.iter().all(|v| v.is_finite()) {
                            rgb[0].max(rgb[1]).max(rgb[2]).max(1.0_f32)
                        } else {
                            1.0_f32
                        }
                    })
                    .reduce(|| 1.0_f32, f32::max)
            } else {
                let mut peak = 1.0_f32;
                for (src, dst) in rgba_f32.chunks_exact(4).take(pixel_count).zip(rgba16f.chunks_exact_mut(4)) {
                    let rgb = [src[0] * scale, src[1] * scale, src[2] * scale];
                    if rgb.iter().all(|v| v.is_finite()) {
                        peak = peak.max(rgb[0]).max(rgb[1]).max(rgb[2]);
                    }
                    write_f16_rgba(dst, rgb, src[3]);
                }
                peak
            };
            (w, h, rgba16f, peak_val, info.pixel_format.label().to_string())
        };

        let is_hdr = info.pixel_format.is_hdr_linear() || info.icc_hdr_kind.is_hdr();
        let exif_orient = jxr_orientation_to_exif(info.orientation);
        let (rgba16f, out_w, out_h) = if jxr_needs_orient(w, h, &info, exif_orient) {
            crate::media::decode::orient_interleaved(rgba16f, w, h, 4, exif_orient)
        } else {
            (rgba16f, w, h)
        };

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
            width: out_w,
            height: out_h,
            kind,
            color_space: super::LinearColorSpace::ScRgb,
            rgba16f,
            bit_depth: info.pixel_format.bit_depth(),
            max_nits,
            profile_label,
        })
    }

    #[cfg(not(windows))]
    {
        let _ = (info, WINDOWS_SCRGB_TO_BT2408);
        Err(MiaoError::UnsupportedFormat("当前平台暂不支持 JPEG XR (.jxr) 码流解码".into()))
    }
}

pub fn decode_jxr_srgb(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    let info = parse_jxr_header(bytes)?;
    if info.pixel_format.is_hdr_linear() || info.icc_hdr_kind.is_hdr() {
        return decode_jxr_hdr(bytes)?.to_srgb_rgba8(ToneMapOperator::Auto, 0.0);
    }
    #[cfg(windows)]
    {
        let (w, h, rgba) = wic::decode_jxr_rgba8(bytes)?;
        let exif_orient = jxr_orientation_to_exif(info.orientation);
        let (rgba, out_w, out_h) = if jxr_needs_orient(w, h, &info, exif_orient) {
            crate::media::decode::orient_interleaved(rgba, w, h, 4, exif_orient)
        } else {
            (rgba, w, h)
        };
        DecodedImage::new(out_w, out_h, rgba)
    }
    #[cfg(not(windows))]
    Err(MiaoError::UnsupportedFormat("当前平台暂不支持 JPEG XR (.jxr) 码流解码".into()))
}

#[cfg(test)]
#[path = "jxr_tests.rs"]
mod tests;
