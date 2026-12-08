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
    linear_to_srgb, sanitize_f32_for_f16, soft_gamut_compress, tone_map_aces, tone_map_agx,
    tone_map_bt2390_with_params, tone_map_reinhard_fast, Bt2390Params,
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
    /// 性能档快速 Reinhard 映射（§3.1 / §5.2）
    FastReinhard,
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
        let bt2390_params = Bt2390Params::new(self.max_nits, 1.0);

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
                    ToneMapOperator::Bt2390 => {
                        tone_map_bt2390_with_params([r, g, b], &bt2390_params)
                    }
                    ToneMapOperator::Aces => tone_map_aces([r, g, b]),
                    ToneMapOperator::FastReinhard => tone_map_reinhard_fast([r, g, b]),
                    ToneMapOperator::LinearClamp | ToneMapOperator::Auto => {
                        let c = soft_gamut_compress([r, g, b]);
                        [c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0)]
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

        // 预计算每列 x 采样坐标，消除 dw * dh 次浮点除法与 floor()
        let x_samples: Vec<(usize, usize, f32)> = (0..dw)
            .map(|x| {
                let fx = if dw > 1 {
                    (x as f32) * ((sw - 1) as f32) / ((dw - 1) as f32)
                } else {
                    0.0
                };
                let x0 = (fx.floor() as usize).min(sw.saturating_sub(1));
                let x1 = (x0 + 1).min(sw.saturating_sub(1));
                (x0 * 4, x1 * 4, fx - (x0 as f32))
            })
            .collect();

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
                let inv_ty = 1.0 - ty;
                let row0 = y0 * sw * 4;
                let row1 = y1 * sw * 4;

                for (x, &(x0_off, x1_off, tx)) in x_samples.iter().enumerate() {
                    let inv_tx = 1.0 - tx;
                    let i00 = row0 + x0_off;
                    let i10 = row0 + x1_off;
                    let i01 = row1 + x0_off;
                    let i11 = row1 + x1_off;
                    let out_i = x * 4;

                    for c in 0..4 {
                        let v00 = f16::from_bits(src[i00 + c]).to_f32();
                        let v10 = f16::from_bits(src[i10 + c]).to_f32();
                        let v01 = f16::from_bits(src[i01 + c]).to_f32();
                        let v11 = f16::from_bits(src[i11 + c]).to_f32();
                        let top = v00 * inv_tx + v10 * tx;
                        let bot = v01 * inv_tx + v11 * tx;
                        let v = sanitize_f32_for_f16(top * inv_ty + bot * ty);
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

/// 从 ICC Profile 二进制数据中仅解析 `'desc'`（`desc` / `mluc`）文本标签描述（严禁扫描原始 LUT 二进制表）。
pub fn extract_icc_description_ascii(icc: &[u8]) -> Option<String> {
    if icc.len() < 132 || &icc[36..40] != b"acsp" {
        return None;
    }
    let tag_count = u32::from_be_bytes([icc[128], icc[129], icc[130], icc[131]]) as usize;
    let max_tags = tag_count.min(256);
    for i in 0..max_tags {
        let entry_off = 132usize.checked_add(i.checked_mul(12)?)?;
        if entry_off + 12 > icc.len() {
            break;
        }
        if &icc[entry_off..entry_off + 4] != b"desc" {
            continue;
        }
        let data_off = u32::from_be_bytes([
            icc[entry_off + 4],
            icc[entry_off + 5],
            icc[entry_off + 6],
            icc[entry_off + 7],
        ]) as usize;
        let data_len = u32::from_be_bytes([
            icc[entry_off + 8],
            icc[entry_off + 9],
            icc[entry_off + 10],
            icc[entry_off + 11],
        ]) as usize;
        let end = data_off.checked_add(data_len)?;
        if end > icc.len() || data_len < 12 {
            return None;
        }
        let tag = &icc[data_off..end];
        match &tag[0..4] {
            b"desc" => {
                // ICC v2 textDescriptionType: [0..4]="desc", [8..12]=ascii_count, [12..]=ASCII
                let ascii_len = u32::from_be_bytes([tag[8], tag[9], tag[10], tag[11]]) as usize;
                let s_end = 12usize.checked_add(ascii_len)?.min(tag.len());
                let raw = &tag[12..s_end];
                let clean = String::from_utf8_lossy(raw)
                    .trim_end_matches('\0')
                    .trim()
                    .to_string();
                if !clean.is_empty() {
                    return Some(clean);
                }
            }
            b"mluc" => {
                // ICC v4 multiLocalizedUnicodeType: [8..12]=record_count, [12..16]=record_size(>=12)
                if tag.len() < 16 {
                    return None;
                }
                let rec_count =
                    (u32::from_be_bytes([tag[8], tag[9], tag[10], tag[11]]) as usize).min(32);
                let rec_size =
                    (u32::from_be_bytes([tag[12], tag[13], tag[14], tag[15]]) as usize).max(12);
                for r in 0..rec_count {
                    let roff = 16usize.checked_add(r.checked_mul(rec_size)?)?;
                    if roff + 12 > tag.len() {
                        break;
                    }
                    let slen =
                        u32::from_be_bytes([tag[roff + 4], tag[roff + 5], tag[roff + 6], tag[roff + 7]])
                            as usize;
                    let soff = u32::from_be_bytes([
                        tag[roff + 8],
                        tag[roff + 9],
                        tag[roff + 10],
                        tag[roff + 11],
                    ]) as usize;
                    let send = soff.checked_add(slen)?.min(tag.len());
                    if soff >= send || (send - soff) < 2 {
                        continue;
                    }
                    let u16s: Vec<u16> = tag[soff..send]
                        .chunks_exact(2)
                        .map(|b| u16::from_be_bytes([b[0], b[1]]))
                        .collect();
                    let decoded = String::from_utf16_lossy(&u16s).trim().to_string();
                    if !decoded.is_empty() {
                        return Some(decoded);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// 从 ICC Profile 的 `cicp` 标签或 `desc` 描述文本精确识别 HDR 传输特性与色域（杜绝二进制 LUT 误匹配 `"pq"`）。
pub fn detect_hdr_from_icc_profile(icc: &[u8]) -> Option<math::Cicp> {
    if icc.len() < 132 || &icc[36..40] != b"acsp" {
        return None;
    }
    // 1. 优先读取 ICC v4.4 标准 `cicp` 标签（若存在，精确 4 字节）
    let tag_count = (u32::from_be_bytes([icc[128], icc[129], icc[130], icc[131]]) as usize).min(256);
    for i in 0..tag_count {
        let entry_off = 132 + i * 12;
        if entry_off + 12 > icc.len() {
            break;
        }
        if &icc[entry_off..entry_off + 4] == b"cicp" {
            let data_off = u32::from_be_bytes([
                icc[entry_off + 4],
                icc[entry_off + 5],
                icc[entry_off + 6],
                icc[entry_off + 7],
            ]) as usize;
            let data_len = u32::from_be_bytes([
                icc[entry_off + 8],
                icc[entry_off + 9],
                icc[entry_off + 10],
                icc[entry_off + 11],
            ]) as usize;
            if data_len >= 12 && data_off.saturating_add(12) <= icc.len() {
                let c = math::Cicp::from_raw(
                    icc[data_off + 8],
                    icc[data_off + 9],
                    icc[data_off + 10],
                    icc[data_off + 11] != 0,
                );
                if c.is_hdr() {
                    return Some(c);
                }
            }
        }
    }

    // 2. 兜底仅检查标准 `'desc'` 文本描述字段（避免把 LUT 里的随机字节 0x50 0x51 误判为 PQ）
    let desc = extract_icc_description_ascii(icc)?;
    let lower = desc.to_ascii_lowercase();
    let is_pq = lower.contains("2084")
        || lower.contains("st2084")
        || lower.contains("st 2084")
        || contains_word(&lower, "pq");
    let is_hlg = lower.contains("hlg")
        || lower.contains("std-b67")
        || lower.contains("arib")
        || contains_word(&lower, "b67");
    let transfer = if is_pq {
        math::TransferFunction::Pq
    } else if is_hlg {
        math::TransferFunction::Hlg
    } else {
        return None;
    };
    let primaries = if lower.contains("2020") || lower.contains("2100") {
        math::ColorPrimaries::Bt2020
    } else if lower.contains("p3") {
        math::ColorPrimaries::DisplayP3
    } else {
        math::ColorPrimaries::Bt709
    };
    Some(math::Cicp {
        primaries,
        transfer,
        matrix_coeffs: 0,
        full_range: true,
    })
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let wlen = word.len();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(word) {
        let pos = start + rel;
        let before_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let after_ok = pos + wlen == bytes.len() || !bytes[pos + wlen].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}
