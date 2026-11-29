//! HDR 统一中间表示、格式探测、色调映射与缩放（覆盖 9 种 HDR 格式 / 3 大范式）。
//!
//! ## 三大 HDR 范式归一化
//! - **范式 A（场景线性浮点 `SceneLinear`）**：OpenEXR、Radiance HDR、Float TIFF、相机 RAW 线性显影
//! - **范式 B（显示参考 CICP `DisplayPQ` / `DisplayHLG`）**：PNG 3rd Edition、AVIF、JPEG XL、10-bit HEIC
//! - **范式 C（双层增益图 `GainMap`）**：Ultra HDR JPEG、Apple HDR HEIC Gain Map
//!
//! 所有范式均归一化为线性 scRGB `RGBA16F`（Rec.709 原色、`1.0` = 203 nits 参考白、保留负值表达广色域）：
//! - **瀑布流缩略图（SSD 缓存）**：Rust 侧快速色调映射（SceneLinear→AgX、PQ/HLG→BT.2390、GainMap→原 SDR 底图）
//!   编码为紧凑 8-bit sRGB WebP；
//! - **Lightbox 大图预览（GPU 显存）**：直接把线性 `RGBA16F` 上传至 Qt 6 `QRhiTexture::RGBA16F`，
//!   由 GLSL 440 着色器实时完成 EV 曝光补偿与色调映射 / HDR 直出。

pub mod exr;
pub mod isobmff;
pub mod jxr;
pub mod math;
pub mod png3;
pub mod raw;
pub mod tiff_hdr;
pub mod ultrahdr;

use half::f16;
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;
use super::format::ImageFormat;
use super::resize::fit_dimensions;

use self::math::{
    linear_to_srgb, sanitize_f32_for_f16, tone_map_aces, tone_map_agx, tone_map_bt2390,
};

/// HDR 编码范式枚举（与 `assets.hdr_type` 数据库列严格对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HdrKind {
    #[default]
    None,
    /// OpenEXR / Radiance HDR / Float TIFF / Linear RAW -> SDR 默认用 AgX
    SceneLinear,
    /// PNG 3rd / AVIF / JXL / HEIC (ST 2084 PQ) -> SDR 默认用 BT.2390
    DisplayPQ,
    /// HEIC / AVIF / PNG 3rd / JXL (ARIB STD-B67 HLG) -> SDR 默认用 BT.2390
    DisplayHLG,
    /// Ultra HDR JPEG / Apple HEIC Gain Map -> SDR 直接用原底图，HDR 动态合成
    GainMap,
}

impl HdrKind {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SceneLinear => "scene_linear",
            Self::DisplayPQ => "pq",
            Self::DisplayHLG => "hlg",
            Self::GainMap => "gain_map",
        }
    }

    pub fn parse_db_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "scene_linear" | "linear" | "exr" | "hdr" | "raw" => Self::SceneLinear,
            "pq" | "st2084" => Self::DisplayPQ,
            "hlg" | "b67" => Self::DisplayHLG,
            "gain_map" | "gainmap" | "ultrahdr" => Self::GainMap,
            _ => Self::None,
        }
    }

    pub fn is_hdr(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// CPU 色调映射算子选择（用于缩略图 WebP 编码与离线渲染）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToneMapOperator {
    /// 按 `HdrKind` 自动选择最优算子（SceneLinear→AgX，PQ/HLG/GainMap→BT.2390）
    #[default]
    Auto,
    AgX,
    Bt2390,
    Aces,
    LinearClamp,
}

/// 轻量 HDR 元数据探测结果（入库与检查器展示用）。
#[derive(Debug, Clone, PartialEq)]
pub struct HdrMetadata {
    pub kind: HdrKind,
    pub bit_depth: u8,
    pub profile_label: String,
    pub max_nits: f32,
}

/// 统一线性 scRGB `RGBA16F` 中间图像缓冲。
#[derive(Clone)]
pub struct HdrLinearImage {
    pub width: u32,
    pub height: u32,
    pub kind: HdrKind,
    /// 线性 scRGB RGBA16F（每通道 IEEE 754 binary16 位表示，1.0 = 203 nits）
    pub rgba16f: Vec<u16>,
    pub bit_depth: u8,
    pub max_nits: f32,
    pub profile_label: String,
}

impl std::fmt::Debug for HdrLinearImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HdrLinearImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("kind", &self.kind)
            .field("bit_depth", &self.bit_depth)
            .field("max_nits", &self.max_nits)
            .field("profile_label", &self.profile_label)
            .field("half_len", &self.rgba16f.len())
            .finish()
    }
}

impl HdrLinearImage {
    /// 快速 CPU 色调映射为 8-bit sRGB `DecodedImage`（供画廊 WebP 缩略图与主色提取使用）。
    pub fn to_srgb_rgba8(&self, op: ToneMapOperator, exposure_ev: f32) -> MiaoResult<DecodedImage> {
        let pixel_count = (self.width as usize)
            .checked_mul(self.height as usize)
            .ok_or_else(|| MiaoError::DecodeFailed("HDR 图像尺寸溢出".into()))?;
        if self.rgba16f.len() != pixel_count * 4 {
            return Err(MiaoError::DecodeFailed("HDR RGBA16F 缓冲区长度不匹配".into()));
        }

        let effective_op = match op {
            ToneMapOperator::Auto => match self.kind {
                HdrKind::SceneLinear => ToneMapOperator::AgX,
                HdrKind::DisplayPQ | HdrKind::DisplayHLG | HdrKind::GainMap => {
                    ToneMapOperator::Bt2390
                }
                HdrKind::None => ToneMapOperator::LinearClamp,
            },
            other => other,
        };
        let gain = 2.0_f32.powf(exposure_ev);
        let mut rgba = vec![0u8; pixel_count * 4];
        let src = &self.rgba16f;
        let max_nits = self.max_nits;

        rgba.par_chunks_mut(4)
            .enumerate()
            .for_each(|(i, dst_px)| {
                let s = i * 4;
                let r = f16::from_bits(src[s]).to_f32() * gain;
                let g = f16::from_bits(src[s + 1]).to_f32() * gain;
                let b = f16::from_bits(src[s + 2]).to_f32() * gain;
                let a = f16::from_bits(src[s + 3]).to_f32().clamp(0.0, 1.0);

                let mapped = match effective_op {
                    ToneMapOperator::AgX => tone_map_agx([r, g, b]),
                    ToneMapOperator::Bt2390 => tone_map_bt2390([r, g, b], max_nits),
                    ToneMapOperator::Aces => tone_map_aces([r, g, b]),
                    ToneMapOperator::LinearClamp | ToneMapOperator::Auto => {
                        [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
                    }
                };

                dst_px[0] = (linear_to_srgb(mapped[0]) * 255.0).round() as u8;
                dst_px[1] = (linear_to_srgb(mapped[1]) * 255.0).round() as u8;
                dst_px[2] = (linear_to_srgb(mapped[2]) * 255.0).round() as u8;
                dst_px[3] = (a * 255.0).round() as u8;
            });

        DecodedImage::new(self.width, self.height, rgba)
    }

    /// 线性空间多核双线性缩小至长边不超过 `max_edge`（保留完整浮点 HDR 动态范围与广色域负值）。
    pub fn resize_max_edge(&self, max_edge: u32) -> MiaoResult<Self> {
        let (tw, th) = fit_dimensions(self.width, self.height, max_edge);
        if tw == self.width && th == self.height {
            return Ok(self.clone());
        }
        let sw = self.width as usize;
        let sh = self.height as usize;
        let dw = tw as usize;
        let dh = th as usize;
        let src = &self.rgba16f;
        let mut dst = vec![0u16; dw * dh * 4];

        dst.par_chunks_mut(dw * 4)
            .enumerate()
            .for_each(|(y, dst_row)| {
                let fy = if dh > 1 {
                    (y as f32) * ((sh - 1) as f32) / ((dh - 1) as f32)
                } else {
                    0.0
                };
                let y0 = (fy.floor() as usize).min(sh.saturating_sub(1));
                let y1 = (y0 + 1).min(sh.saturating_sub(1));
                let ty = fy - (y0 as f32);

                for x in 0..dw {
                    let fx = if dw > 1 {
                        (x as f32) * ((sw - 1) as f32) / ((dw - 1) as f32)
                    } else {
                        0.0
                    };
                    let x0 = (fx.floor() as usize).min(sw.saturating_sub(1));
                    let x1 = (x0 + 1).min(sw.saturating_sub(1));
                    let tx = fx - (x0 as f32);

                    let i00 = (y0 * sw + x0) * 4;
                    let i10 = (y0 * sw + x1) * 4;
                    let i01 = (y1 * sw + x0) * 4;
                    let i11 = (y1 * sw + x1) * 4;
                    let out_i = x * 4;

                    for c in 0..4 {
                        let v00 = f16::from_bits(src[i00 + c]).to_f32();
                        let v10 = f16::from_bits(src[i10 + c]).to_f32();
                        let v01 = f16::from_bits(src[i01 + c]).to_f32();
                        let v11 = f16::from_bits(src[i11 + c]).to_f32();
                        let top = v00 * (1.0 - tx) + v10 * tx;
                        let bot = v01 * (1.0 - tx) + v11 * tx;
                        let v = sanitize_f32_for_f16(top * (1.0 - ty) + bot * ty);
                        dst_row[out_i + c] = f16::from_f32(v).to_bits();
                    }
                }
            });

        Ok(Self {
            width: tw,
            height: th,
            kind: self.kind,
            rgba16f: dst,
            bit_depth: self.bit_depth,
            max_nits: self.max_nits,
            profile_label: self.profile_label.clone(),
        })
    }
}

/// 跨 9 种格式的轻量 HDR 元数据探测（仅扫描头部/盒子，不做全图解码）。
pub fn probe_hdr_metadata(fmt: ImageFormat, ext: &str, bytes: &[u8]) -> Option<HdrMetadata> {
    match fmt {
        ImageFormat::Exr => exr::probe_exr_metadata(bytes),
        ImageFormat::RadianceHdr => raw::probe_radiance_hdr_metadata(bytes),
        ImageFormat::Png => png3::probe_png_hdr(bytes),
        ImageFormat::Jpeg => ultrahdr::probe_ultrahdr(bytes),
        ImageFormat::Tiff => tiff_hdr::probe_tiff_hdr(bytes),
        ImageFormat::Avif => isobmff::probe_isobmff(bytes).to_hdr_metadata("AVIF"),
        ImageFormat::Heif => isobmff::probe_isobmff(bytes).to_hdr_metadata("HEIF/HEIC"),
        ImageFormat::Jxl => isobmff::probe_jxl(bytes),
        ImageFormat::Jxr => jxr::probe_jxr_metadata(bytes),
        ImageFormat::CameraRaw => Some(raw::probe_camera_raw_metadata(ext)),
        _ => None,
    }
}

/// Tier 1 纯 Rust HDR 线性解码（支持 OpenEXR、Radiance HDR、JPEG XR、PNG 3rd、Ultra HDR JPEG、Float/ICC TIFF）。
///
/// 返回 `Ok(None)` 表示该文件是普通 SDR 或需要 Tier 2（AVIF/HEIC/JXL/RAW 线性显影）。
pub fn decode_hdr_linear_tier1(
    fmt: ImageFormat,
    bytes: &[u8],
) -> MiaoResult<Option<HdrLinearImage>> {
    match fmt {
        ImageFormat::Exr => exr::decode_exr(bytes).map(Some),
        ImageFormat::RadianceHdr => raw::decode_radiance_hdr(bytes).map(Some),
        ImageFormat::Jxr => jxr::decode_jxr_hdr(bytes).map(Some),
        ImageFormat::Png => png3::decode_png_hdr(bytes),
        ImageFormat::Jpeg => ultrahdr::decode_ultrahdr_linear(bytes, 1.0),
        ImageFormat::Tiff => tiff_hdr::decode_tiff_hdr(bytes),
        _ => Ok(None),
    }
}

#[cfg(test)]
#[path = "hdr_tests.rs"]
mod tests;
