//! Radiance HDR、相机 RAW 快速内嵌预览提取，以及 Tier 2 PFM 浮点桥接。
//!
//! - **Radiance HDR (`.hdr`/`.pic`/`.rgbe`)**：用 `image` 内置纯 Rust `HdrDecoder` 直接输出
//!   线性浮点 `HdrLinearImage`（自动解析 `EXPOSURE=` 与 `PRIMARIES=` 头）；
//! - **相机 RAW（DNG / CR2 / CR3 / NEF / ARW / RAF / ORF / RW2 / PEF 等）**：
//!   - 瀑布流缩略图与默认 0ms 预览：纯 Rust 提取 RAW 文件内嵌的高清 JPEG 预览图（零外部进程）；
//!   - HDR 线性显影模式：由 Tier 2 ImageMagick（LibRaw 0.22.3 Q16-HDRI）输出 32-bit 浮点 PFM，
//!     经本模块解析为线性 scRGB `RGBA16F` 送入 GPU 着色器实时调曝光；
//! - **PFM 浮点解析**：同时承接 AVIF / HEIC / JXL / 复杂 EXR / RAW 的 Tier 2 HDRI 浮点回流。

use std::io::Cursor;

use image::codecs::hdr::HdrDecoder;
use image::ImageDecoder;

use half::f16;
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    chromaticities_to_rec709_matrix, hlg_rgb_to_scrgb, mul_mat3, pq_eotf_to_scrgb,
    primaries_to_rec709_matrix, sanitize_f32_for_f16, Cicp, TransferFunction, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

/// 快速探测 Radiance HDR 元数据。
pub fn probe_radiance_hdr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    if bytes.len() < 10
        || !(bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE"))
    {
        return None;
    }
    Some(HdrMetadata {
        kind: HdrKind::SceneLinear,
        bit_depth: 32,
        profile_label: "Radiance RGBE (Linear)".to_string(),
        max_nits: 1000.0,
    })
}

/// 纯 Rust 解码 Radiance HDR (`.hdr` / `.pic` / `.rgbe`) 为线性 scRGB `RGBA16F`。
pub fn decode_radiance_hdr(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let primaries_mat = parse_radiance_primaries(bytes).unwrap_or(MAT3_IDENTITY);
    let dec = HdrDecoder::new(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("Radiance HDR 头部解析失败: {e}")))?;
    let (w, h) = dec.dimensions();
    let pixel_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| MiaoError::DecodeFailed("Radiance HDR 尺寸溢出".into()))?;
    let rgb_len = pixel_count
        .checked_mul(12)
        .ok_or_else(|| MiaoError::DecodeFailed("Radiance HDR 像素缓冲溢出".into()))?;
    let rgba16f_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| MiaoError::DecodeFailed("Radiance HDR 输出缓冲溢出".into()))?;
    let mut rgb_bytes = vec![0u8; rgb_len]; // Rgb32F = 3 * 4 bytes
    dec.read_image(&mut rgb_bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("Radiance HDR 像素解码失败: {e}")))?;

    // 单遍 Rayon 融合直出 RGBA16F，跳过 16B/px 中间 Vec<f32> 分配
    let need_mat = primaries_mat != MAT3_IDENTITY;
    let one_f16 = f16::from_f32(1.0).to_bits();
    let mut rgba16f = vec![0u16; rgba16f_len];
    rgba16f
        .par_chunks_exact_mut(4)
        .zip(rgb_bytes.par_chunks_exact(12))
        .for_each(|(dst, src)| {
            let r = f32::from_ne_bytes(src[0..4].try_into().unwrap());
            let g = f32::from_ne_bytes(src[4..8].try_into().unwrap());
            let b = f32::from_ne_bytes(src[8..12].try_into().unwrap());
            let mapped = if need_mat {
                mul_mat3(&primaries_mat, [r, g, b])
            } else {
                [r, g, b]
            };
            dst[0] = f16::from_f32(sanitize_f32_for_f16(mapped[0])).to_bits();
            dst[1] = f16::from_f32(sanitize_f32_for_f16(mapped[1])).to_bits();
            dst[2] = f16::from_f32(sanitize_f32_for_f16(mapped[2])).to_bits();
            dst[3] = one_f16;
        });

    Ok(HdrLinearImage {
        width: w,
        height: h,
        kind: HdrKind::SceneLinear,
        rgba16f,
        bit_depth: 32,
        max_nits: 1000.0,
        profile_label: "Radiance RGBE (Linear)".to_string(),
    })
}

fn parse_radiance_primaries(bytes: &[u8]) -> Option<super::math::Mat3> {
    let head_len = bytes.len().min(2048);
    let head = String::from_utf8_lossy(&bytes[..head_len]);
    for line in head.lines() {
        if let Some(rest) = line.strip_prefix("PRIMARIES=") {
            let nums: Vec<f32> = rest
                .split_whitespace()
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if nums.len() >= 8 {
                return Some(chromaticities_to_rec709_matrix([
                    nums[0], nums[1], nums[2], nums[3], nums[4], nums[5], nums[6], nums[7],
                ]));
            }
        }
        if line.is_empty() {
            break;
        }
    }
    None
}

/// 相机 RAW 文件头元信息（默认标记为 `SceneLinear` 以便画廊与 Lightbox 显示 RAW/HDR 能力）。
pub fn probe_camera_raw_metadata(ext: &str) -> HdrMetadata {
    HdrMetadata {
        kind: HdrKind::SceneLinear,
        bit_depth: 14,
        profile_label: format!("Camera RAW ({})", ext.to_ascii_uppercase()),
        max_nits: 1000.0,
    }
}

/// 纯 Rust 极速提取相机 RAW 内嵌的最大高清 JPEG 预览图（用于瀑布流缩略图与 0ms 首帧预览）。
///
/// 策略：
/// 1. 富士 RAF：头部 84..92 字节直接给出内嵌全尺寸 JPEG 的偏移与长度；
/// 2. 佳能 CR3 / 通用 TIFF-RAW（DNG / CR2 / NEF / ARW / ORF / RW2 / PEF / SRW 等）：
///    扫描文件内所有完整的 JPEG（`FF D8 FF` 到 `FF D9`），优先选取载荷最大的有效 JPEG
///    （通常为全尺寸/半尺寸机内预览，避开 160×120 小缩略图）。
pub fn extract_raw_embedded_jpeg(bytes: &[u8]) -> Option<&[u8]> {
    // 1) Fujifilm RAF 精确偏移
    if bytes.len() >= 92 && bytes.starts_with(b"FUJIFILMCCD-RAW ") {
        let off = u32::from_be_bytes(bytes[84..88].try_into().ok()?) as usize;
        let len = u32::from_be_bytes(bytes[88..92].try_into().ok()?) as usize;
        if let Some(end) = off.checked_add(len) {
            if len >= 512 && end <= bytes.len() && bytes[off..off + 3] == [0xFF, 0xD8, 0xFF] {
                return Some(&bytes[off..end]);
            }
        }
    }

    // 2) 扫描最大内嵌 JPEG（限制扫描前 24MB，绝大多数机内预览都位于文件头部区域）
    let limit = bytes.len().min(24 * 1024 * 1024);
    let mut best: Option<&[u8]> = None;
    let mut pos = 0usize;

    while pos + 4 < limit {
        // 寻找 JPEG SOI + marker (FF D8 FF E0/E1/DB/C0/C4)
        if bytes[pos] == 0xFF
            && bytes[pos + 1] == 0xD8
            && bytes[pos + 2] == 0xFF
            && matches!(bytes[pos + 3], 0xE0 | 0xE1 | 0xDB | 0xC0 | 0xC4 | 0xFE)
        {
            if let Some(end) = scan_jpeg_end(bytes, pos) {
                let slice = &bytes[pos..end];
                if slice.len() >= 256 && best.is_none_or(|b| slice.len() > b.len()) {
                    best = Some(slice);
                }
                pos = end;
                continue;
            }
        }
        pos += 1;
    }
    best
}

fn scan_jpeg_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut p = start + 2;
    let max_end = bytes.len().min(start + 16 * 1024 * 1024);
    while p + 4 <= max_end {
        if bytes[p] != 0xFF {
            return None;
        }
        while p < max_end && bytes[p] == 0xFF {
            p += 1;
        }
        if p >= max_end {
            return None;
        }
        let marker = bytes[p];
        p += 1;
        if marker == 0xDA {
            // 扫描 SOS 后的熵数据直到合法 EOI (FF D9)
            while p + 1 < max_end {
                if bytes[p] == 0xFF && bytes[p + 1] == 0xD9 {
                    return Some(p + 2);
                }
                p += 1;
            }
            return None;
        }
        if marker == 0xD9 {
            return Some(p);
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if p + 2 > max_end {
            return None;
        }
        let seg_len = u16::from_be_bytes([bytes[p], bytes[p + 1]]) as usize;
        if seg_len < 2 || p + seg_len > max_end {
            return None;
        }
        p += seg_len;
    }
    None
}

/// 解析 ImageMagick HDRI 输出的二进制 PFM（Portable Float Map，`PF` 3 通道 / `Pf` 1 通道），
/// 并按需要应用 CICP 逆 EOTF 与色域矩阵转换，输出统一线性 scRGB `HdrLinearImage`。
pub fn decode_pfm_to_hdr(
    pfm: &[u8],
    kind: HdrKind,
    cicp: Option<Cicp>,
    already_linear: bool,
    bit_depth: u8,
    max_nits: f32,
    profile_label: String,
) -> MiaoResult<HdrLinearImage> {
    let (channels, w, h, little_endian, scale, data_start) = parse_pfm_header(pfm)?;
    let pixel_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 尺寸溢出".into()))?;
    let expected_bytes = pixel_count
        .checked_mul(channels)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 字节数溢出".into()))?;
    let data_end = data_start
        .checked_add(expected_bytes)
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 数据边界溢出".into()))?;
    if data_end > pfm.len() {
        return Err(MiaoError::DecodeFailed(format!(
            "PFM 浮点载荷截断：期望 {expected_bytes} 字节，实际 {}",
            pfm.len().saturating_sub(data_start)
        )));
    }

    let raw = &pfm[data_start..data_end];
    let rd_f32 = |off: usize| -> f32 {
        let b: [u8; 4] = raw[off..off + 4].try_into().unwrap();
        let v = if little_endian {
            f32::from_le_bytes(b)
        } else {
            f32::from_be_bytes(b)
        };
        v * scale
    };

    let mat = cicp
        .map(|c| primaries_to_rec709_matrix(c.primaries))
        .unwrap_or(MAT3_IDENTITY);
    let need_mat = mat != MAT3_IDENTITY;

    let wu = w as usize;
    let hu = h as usize;
    let rgba16f_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 输出缓冲溢出".into()))?;
    let mut rgba16f = vec![0u16; rgba16f_len];
    let one_f16 = f16::from_f32(1.0).to_bits();

    // Rayon 多核融合单遍扫描：垂直翻转 + PQ/HLG EOTF + 3x3 原色矩阵 + 直接打包 RGBA16F（省去 44MB 中间 Vec<f32>）
    rgba16f
        .par_chunks_mut(wu * 4)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let src_y = hu - 1 - y;
            let row_px_base = src_y * wu;
            for x in 0..wu {
                let src_px = row_px_base + x;
                let rgb_in = if channels == 3 {
                    let o = src_px * 12;
                    [rd_f32(o), rd_f32(o + 4), rd_f32(o + 8)]
                } else {
                    let g = rd_f32(src_px * 4);
                    [g, g, g]
                };

                let linear_src = if already_linear {
                    rgb_in
                } else if let Some(c) = cicp {
                    match c.transfer {
                        TransferFunction::Pq => [
                            pq_eotf_to_scrgb(rgb_in[0]),
                            pq_eotf_to_scrgb(rgb_in[1]),
                            pq_eotf_to_scrgb(rgb_in[2]),
                        ],
                        TransferFunction::Hlg => hlg_rgb_to_scrgb(rgb_in, c.primaries),
                        _ => rgb_in,
                    }
                } else {
                    rgb_in
                };

                let mapped = if need_mat {
                    mul_mat3(&mat, linear_src)
                } else {
                    linear_src
                };
                let d = x * 4;
                dst_row[d] = f16::from_f32(sanitize_f32_for_f16(mapped[0])).to_bits();
                dst_row[d + 1] = f16::from_f32(sanitize_f32_for_f16(mapped[1])).to_bits();
                dst_row[d + 2] = f16::from_f32(sanitize_f32_for_f16(mapped[2])).to_bits();
                dst_row[d + 3] = one_f16;
            }
        });

    Ok(HdrLinearImage {
        width: w,
        height: h,
        kind,
        rgba16f,
        bit_depth,
        max_nits,
        profile_label,
    })
}

fn parse_pfm_header(pfm: &[u8]) -> MiaoResult<(usize, u32, u32, bool, f32, usize)> {
    let mut idx = 0usize;
    let next_line = |pos: &mut usize| -> MiaoResult<&str> {
        let start = *pos;
        while *pos < pfm.len() && pfm[*pos] != b'\n' {
            *pos += 1;
        }
        if *pos >= pfm.len() {
            return Err(MiaoError::DecodeFailed("PFM 头部不完整".into()));
        }
        let line = std::str::from_utf8(&pfm[start..*pos])
            .map_err(|_| MiaoError::DecodeFailed("PFM 头部非 UTF-8".into()))?
            .trim();
        *pos += 1;
        Ok(line)
    };

    let magic = next_line(&mut idx)?;
    let channels = match magic {
        "PF" => 3usize,
        "Pf" => 1usize,
        other => {
            return Err(MiaoError::DecodeFailed(format!("非法 PFM 魔数: {other:?}")));
        }
    };
    let dims = next_line(&mut idx)?;
    let mut parts = dims.split_whitespace();
    let w: u32 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .filter(|&v| v > 0)
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 宽度无效".into()))?;
    let h: u32 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .filter(|&v| v > 0)
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 高度无效".into()))?;
    let scale_raw: f32 = next_line(&mut idx)?
        .parse()
        .map_err(|_| MiaoError::DecodeFailed("PFM 缩放因子无效".into()))?;
    let little_endian = scale_raw < 0.0;
    let scale = scale_raw.abs().max(1e-6);
    Ok((channels, w, h, little_endian, scale, idx))
}
