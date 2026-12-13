//! HDR 统一中间表示、格式探测、色调映射与缩放（覆盖 9 种 HDR 格式 / 3 大范式，统一归一化至线性 scRGB `RGBA16F`）。

pub mod avif;
pub mod dds;
pub mod exr;
pub mod heif;
pub mod isobmff;
pub mod jxl;
pub mod jxr;
pub mod math;
pub mod png3;
pub mod raw;
pub mod tiff_hdr;
pub mod ultrahdr;
pub mod ultrahdr_encode;
mod ultrahdr_meta;

pub(crate) use ultrahdr_meta::find_jpeg_eoi;

use std::sync::atomic::{AtomicBool, Ordering};

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use half::f16;
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;
use super::format::ImageFormat;
use super::resize::fit_dimensions;

use self::math::{
    linear_to_srgb, mul_mat3, sanitize_f32_for_f16, soft_gamut_compress, tone_map_aces,
    tone_map_agx, tone_map_bt2390_with_params, tone_map_reinhard_fast, Bt2390Params,
    TransferFunction, MAT3_P3_TO_REC709,
};

/// 轨 B 线性 `RGBA16F` 工作空间原色基准（与 GPU `hdr_image.frag` 严格对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinearColorSpace {
    /// 线性 scRGB（Rec.709 原色，`1.0` = 203 nits，允许负值承载超 sRGB 广色域）。
    #[default]
    ScRgb = 0,
    /// 线性 Display P3（P3 原色完全落在 `[0, 1]` 内，适合 3D LUT 屏幕校准与 CMYK 软打样）。
    LinearDisplayP3 = 1,
}

impl LinearColorSpace {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// HDR 编码范式枚举（与 `assets.hdr_type` 数据库列严格对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HdrKind {
    #[default]
    None,
    SceneLinear,
    DisplayPQ,
    DisplayHLG,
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

    pub(crate) fn from_transfer(tf: TransferFunction) -> Self {
        match tf {
            TransferFunction::Pq => Self::DisplayPQ,
            TransferFunction::Hlg => Self::DisplayHLG,
            TransferFunction::Linear => Self::SceneLinear,
            _ => Self::None,
        }
    }
}

/// CPU 色调映射算子选择（用于缩略图 WebP 编码与离线渲染）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToneMapOperator {
    #[default]
    Auto,
    AgX,
    Bt2390,
    Aces,
    FastReinhard,
    LinearClamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HdrMetadata {
    pub kind: HdrKind,
    pub bit_depth: u8,
    pub profile_label: String,
    pub max_nits: f32,
}

/// 统一线性 `RGBA16F` 中间图像缓冲（支持 `scRGB` 与 `Linear Display P3` 两种线性原色空间）。
#[derive(Clone)]
pub struct HdrLinearImage {
    pub width: u32,
    pub height: u32,
    pub kind: HdrKind,
    pub color_space: LinearColorSpace,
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
            .field("color_space", &self.color_space)
            .field("bit_depth", &self.bit_depth)
            .field("max_nits", &self.max_nits)
            .field("profile_label", &self.profile_label)
            .field("half_len", &self.rgba16f.len())
            .finish()
    }
}

impl HdrLinearImage {
    /// 快速 CPU 色调映射为 8-bit sRGB `DecodedImage`。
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
                HdrKind::DisplayPQ | HdrKind::DisplayHLG | HdrKind::GainMap => ToneMapOperator::Bt2390,
                HdrKind::None => ToneMapOperator::LinearClamp,
            },
            other => other,
        };
        let gain = 2.0_f32.powf(exposure_ev);
        let mut rgba = vec![0u8; pixel_count * 4];
        let src = &self.rgba16f;
        let bt2390 = Bt2390Params::new(self.max_nits, 1.0);

        let is_p3 = self.color_space == LinearColorSpace::LinearDisplayP3;
        rgba.par_chunks_mut(4).enumerate().for_each(|(i, dst_px)| {
            let s = i * 4;
            let raw_rgb = [
                f16::from_bits(src[s]).to_f32() * gain,
                f16::from_bits(src[s + 1]).to_f32() * gain,
                f16::from_bits(src[s + 2]).to_f32() * gain,
            ];
            let rgb = if is_p3 { mul_mat3(&MAT3_P3_TO_REC709, raw_rgb) } else { raw_rgb };
            let a = f16::from_bits(src[s + 3]).to_f32().clamp(0.0, 1.0);
            let mapped = match effective_op {
                ToneMapOperator::AgX => tone_map_agx(rgb),
                ToneMapOperator::Bt2390 => tone_map_bt2390_with_params(rgb, &bt2390),
                ToneMapOperator::Aces => tone_map_aces(rgb),
                ToneMapOperator::FastReinhard => tone_map_reinhard_fast(rgb),
                ToneMapOperator::LinearClamp | ToneMapOperator::Auto => {
                    let c = soft_gamut_compress(rgb);
                    [c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0)]
                }
            };
            dst_px[0] = crate::color_core::tpdf_dither_u8(linear_to_srgb(mapped[0]), i * 3);
            dst_px[1] = crate::color_core::tpdf_dither_u8(linear_to_srgb(mapped[1]), i * 3 + 1);
            dst_px[2] = crate::color_core::tpdf_dither_u8(linear_to_srgb(mapped[2]), i * 3 + 2);
            dst_px[3] = (a * 255.0).round() as u8;
        });

        DecodedImage::new(self.width, self.height, rgba)
    }

    /// 线性空间预乘 SIMD `fast_image_resize` `F32x4` Lanczos3 高质量缩小至长边不超过 `max_edge`
    /// （消除 4-tap 双线性混叠与透明边缘暗晕，同时保留 HDR 浮点范围与广色域负值）。
    pub fn resize_max_edge(&self, max_edge: u32) -> MiaoResult<Self> {
        const PAR_PIXEL_THRESHOLD: usize = 65_536;
        if self.width == 0 || self.height == 0 {
            return Err(MiaoError::InvalidArgs("HDR 图像尺寸不得为 0".into()));
        }
        let (sw, sh) = (self.width as usize, self.height as usize);
        let src_px = sw
            .checked_mul(sh)
            .ok_or_else(|| MiaoError::InvalidArgs("HDR 图像尺寸溢出".into()))?;
        let expected_len = src_px
            .checked_mul(4)
            .ok_or_else(|| MiaoError::InvalidArgs("HDR 图像尺寸溢出".into()))?;
        if self.rgba16f.len() < expected_len {
            return Err(MiaoError::InvalidArgs(format!(
                "HDR 像素缓冲长度不足：期望 {expected_len}，实际 {}",
                self.rgba16f.len()
            )));
        }
        let (tw, th) = fit_dimensions(self.width, self.height, max_edge);
        if tw == self.width && th == self.height {
            return Ok(self.clone());
        }
        let (dw, dh) = (tw as usize, th as usize);
        let dst_px = dw * dh;
        let src = &self.rgba16f[..expected_len];

        // 1) 解包 FP16 -> F32x4 并显式执行 Alpha 预乘（与 track_b.rs 保持一致，避免透明边暗晕）
        let mut rgba_f32 = vec![0.0f32; expected_len];
        let any_transparent = AtomicBool::new(false);
        let unpack_premul = |(d, s): (&mut [f32], &[u16])| {
            let a = sanitize_f32_for_f16(f16::from_bits(s[3]).to_f32()).clamp(0.0, 1.0);
            let r = sanitize_f32_for_f16(f16::from_bits(s[0]).to_f32());
            let g = sanitize_f32_for_f16(f16::from_bits(s[1]).to_f32());
            let b = sanitize_f32_for_f16(f16::from_bits(s[2]).to_f32());
            if a < 0.9999 {
                any_transparent.store(true, Ordering::Relaxed);
                d[0] = r * a;
                d[1] = g * a;
                d[2] = b * a;
                d[3] = a;
            } else {
                d[0] = r;
                d[1] = g;
                d[2] = b;
                d[3] = 1.0;
            }
        };
        if src_px >= PAR_PIXEL_THRESHOLD {
            rgba_f32
                .par_chunks_exact_mut(4)
                .zip(src.par_chunks_exact(4))
                .for_each(unpack_premul);
        } else {
            rgba_f32
                .chunks_exact_mut(4)
                .zip(src.chunks_exact(4))
                .for_each(unpack_premul);
        }

        // 2) SIMD `F32x4` Lanczos3 重采样（已显式预乘，设置 `.use_alpha(false)`）
        let mut dst_img = Image::new(tw, th, PixelType::F32x4);
        {
            // SAFETY: `rgba_f32` 为 `Vec<f32>`，4 字节对齐，字节长恰好为 `w * h * 16`，匹配 `PixelType::F32x4`；
            // 块结束即释放 `src_img` 与 `src_bytes`，早于 `drop(rgba_f32)`。
            let src_bytes: &[u8] = unsafe {
                std::slice::from_raw_parts(rgba_f32.as_ptr().cast::<u8>(), rgba_f32.len() * 4)
            };
            let src_img = ImageRef::new(self.width, self.height, src_bytes, PixelType::F32x4)
                .map_err(|e| MiaoError::DecodeFailed(format!("HDR 线性源图封装失败: {e}")))?;
            let mut resizer = Resizer::new();
            let opts = ResizeOptions::new()
                .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
                .use_alpha(false);
            resizer
                .resize(&src_img, &mut dst_img, &opts)
                .map_err(|e| MiaoError::DecodeFailed(format!("HDR 线性 SIMD 缩放失败: {e}")))?;
        }
        drop(rgba_f32);

        // 3) 单遍反预乘并重新打包为 `RGBA16F`（零中间 `Vec<f32>` 分配）
        let dst_bytes = dst_img.into_vec();
        let has_alpha = any_transparent.load(Ordering::Relaxed);
        let one_f16 = f16::from_f32(1.0).to_bits();
        let mut dst = vec![0u16; dst_px * 4];
        let repack = |(out_px, in_bytes): (&mut [u16], &[u8])| {
            let mut r = f32::from_ne_bytes([in_bytes[0], in_bytes[1], in_bytes[2], in_bytes[3]]);
            let mut g = f32::from_ne_bytes([in_bytes[4], in_bytes[5], in_bytes[6], in_bytes[7]]);
            let mut b = f32::from_ne_bytes([in_bytes[8], in_bytes[9], in_bytes[10], in_bytes[11]]);
            if has_alpha {
                let a = f32::from_ne_bytes([in_bytes[12], in_bytes[13], in_bytes[14], in_bytes[15]]).clamp(0.0, 1.0);
                if a > 1e-5 {
                    let inv = 1.0 / a;
                    r *= inv;
                    g *= inv;
                    b *= inv;
                } else {
                    r = 0.0;
                    g = 0.0;
                    b = 0.0;
                }
                out_px[3] = f16::from_f32(a).to_bits();
            } else {
                out_px[3] = one_f16;
            }
            out_px[0] = f16::from_f32(sanitize_f32_for_f16(r)).to_bits();
            out_px[1] = f16::from_f32(sanitize_f32_for_f16(g)).to_bits();
            out_px[2] = f16::from_f32(sanitize_f32_for_f16(b)).to_bits();
        };
        if dst_px >= PAR_PIXEL_THRESHOLD {
            dst.par_chunks_exact_mut(4)
                .zip(dst_bytes.par_chunks_exact(16))
                .for_each(repack);
        } else {
            dst.chunks_exact_mut(4)
                .zip(dst_bytes.chunks_exact(16))
                .for_each(repack);
        }

        Ok(Self {
            width: tw,
            height: th,
            kind: self.kind,
            color_space: self.color_space,
            rgba16f: dst,
            bit_depth: self.bit_depth,
            max_nits: self.max_nits,
            profile_label: self.profile_label.clone(),
        })
    }
}

/// 预计算双线性采样坐标 `(idx0 * stride, idx1 * stride, frac)`，消除内循环重复除法与 `floor`。
pub(crate) fn bilinear_axis_samples(src_len: usize, dst_len: usize, stride: usize) -> Vec<(usize, usize, f32)> {
    let max_idx = src_len.saturating_sub(1);
    (0..dst_len)
        .map(|i| {
            let f = if dst_len > 1 {
                (i as f32) * (max_idx as f32) / ((dst_len - 1) as f32)
            } else {
                0.0
            };
            let i0 = (f.floor() as usize).min(max_idx);
            let i1 = (i0 + 1).min(max_idx);
            (i0 * stride, i1 * stride, f - (i0 as f32))
        })
        .collect()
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
        ImageFormat::Jxl => jxl::probe_jxl_metadata(bytes),
        ImageFormat::Jxr => jxr::probe_jxr_metadata(bytes),
        ImageFormat::Dds => dds::probe_dds_hdr_metadata(bytes),
        ImageFormat::CameraRaw => Some(raw::probe_camera_raw_metadata(ext)),
        _ => None,
    }
}

/// 纯 Rust 原生 HDR 线性解码；返回 `Ok(None)` 表示普通 SDR 或需由 L3 插件处理。
pub fn decode_hdr_linear_tier1(fmt: ImageFormat, bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    match fmt {
        ImageFormat::Exr => exr::decode_exr(bytes).map(Some),
        ImageFormat::RadianceHdr => raw::decode_radiance_hdr(bytes).map(Some),
        ImageFormat::Jxr => jxr::decode_jxr_hdr(bytes).map(Some),
        ImageFormat::Png => png3::decode_png_hdr(bytes),
        ImageFormat::Jpeg => ultrahdr::decode_ultrahdr_linear(bytes, 1.0),
        ImageFormat::Tiff => tiff_hdr::decode_tiff_hdr(bytes),
        ImageFormat::Avif => avif::decode_avif_hdr(bytes),
        ImageFormat::Jxl => jxl::decode_jxl_hdr(bytes),
        ImageFormat::Heif => heif::decode_heif_hdr(bytes),
        ImageFormat::Dds => dds::decode_dds_hdr(bytes),
        _ => Ok(None),
    }
}

/// 在合法 ICC Profile 标签表中定位指定 4 字节签名的载荷切片。
pub(crate) fn find_icc_tag<'a>(icc: &'a [u8], sig: &[u8; 4]) -> Option<&'a [u8]> {
    if icc.len() < 132 || &icc[36..40] != b"acsp" {
        return None;
    }
    let tag_count = (u32::from_be_bytes(icc[128..132].try_into().ok()?) as usize).min(256);
    for i in 0..tag_count {
        let off = 132 + i * 12;
        if off + 12 > icc.len() {
            break;
        }
        if &icc[off..off + 4] == sig {
            let data_off = u32::from_be_bytes(icc[off + 4..off + 8].try_into().ok()?) as usize;
            let data_len = u32::from_be_bytes(icc[off + 8..off + 12].try_into().ok()?) as usize;
            let end = data_off.checked_add(data_len)?;
            if end <= icc.len() {
                return Some(&icc[data_off..end]);
            }
        }
    }
    None
}

/// 从 ICC Profile 的 `'desc'`（`desc` / `mluc`）提取文本描述（绝不扫描原始 LUT 二进制表）。
pub fn extract_icc_description_ascii(icc: &[u8]) -> Option<String> {
    let tag = find_icc_tag(icc, b"desc")?;
    if tag.len() < 12 {
        return None;
    }
    match &tag[0..4] {
        b"desc" => {
            let ascii_len = u32::from_be_bytes(tag[8..12].try_into().ok()?) as usize;
            let s_end = 12usize.checked_add(ascii_len)?.min(tag.len());
            let clean = String::from_utf8_lossy(&tag[12..s_end])
                .trim_end_matches('\0')
                .trim()
                .to_string();
            (!clean.is_empty()).then_some(clean)
        }
        b"mluc" if tag.len() >= 16 => {
            let rec_count = (u32::from_be_bytes(tag[8..12].try_into().ok()?) as usize).min(32);
            let rec_size = (u32::from_be_bytes(tag[12..16].try_into().ok()?) as usize).max(12);
            for r in 0..rec_count {
                let roff = 16usize.checked_add(r.checked_mul(rec_size)?)?;
                if roff + 12 > tag.len() {
                    break;
                }
                let slen = u32::from_be_bytes(tag[roff + 4..roff + 8].try_into().ok()?) as usize;
                let soff = u32::from_be_bytes(tag[roff + 8..roff + 12].try_into().ok()?) as usize;
                let send = soff.checked_add(slen)?.min(tag.len());
                if soff < send && send - soff >= 2 {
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
            None
        }
        _ => None,
    }
}

/// 从 ICC Profile 的 `cicp` 标签或 `desc` 描述文本精确识别 HDR 传输特性与色域。
pub fn detect_hdr_from_icc_profile(icc: &[u8]) -> Option<math::Cicp> {
    if let Some(tag) = find_icc_tag(icc, b"cicp").filter(|t| t.len() >= 12) {
        let c = math::Cicp::from_raw(tag[8], tag[9], tag[10], tag[11] != 0);
        if c.is_hdr() {
            return Some(c);
        }
    }
    let lower = extract_icc_description_ascii(icc)?.to_ascii_lowercase();
    let transfer = if lower.contains("2084") || lower.contains("st2084") || contains_word(&lower, "pq") {
        TransferFunction::Pq
    } else if lower.contains("hlg") || lower.contains("std-b67") || lower.contains("arib") || contains_word(&lower, "b67") {
        TransferFunction::Hlg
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
    Some(math::Cicp { primaries, transfer, matrix_coeffs: 0, full_range: true })
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let (bytes, wlen, mut start) = (haystack.as_bytes(), word.len(), 0);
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

#[cfg(test)]
#[path = "hdr_tests.rs"]
mod tests;
