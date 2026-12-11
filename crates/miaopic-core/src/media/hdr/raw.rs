//! Radiance HDR 与相机 RAW 内嵌高清 JPEG 预览提取。

use std::io::Cursor;

use half::f16;
use image::codecs::hdr::HdrDecoder;
use image::ImageDecoder;
use rawler::decoders::RawDecodeParams;
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use rawler::rawsource::RawSource;
use rawler::Orientation as RawOrientation;
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    chromaticities_to_rec709_matrix, mul_mat3, write_f16_rgb_opaque, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

pub fn probe_radiance_hdr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    (bytes.len() >= 10 && (bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE"))).then(
        || HdrMetadata {
            kind: HdrKind::SceneLinear,
            bit_depth: 32,
            profile_label: "Radiance RGBE (Linear)".to_string(),
            max_nits: 1000.0,
        },
    )
}

/// 纯 Rust 解码 Radiance HDR (`.hdr` / `.pic` / `.rgbe`) 为线性 scRGB `RGBA16F`。
pub fn decode_radiance_hdr(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let primaries_mat = parse_radiance_primaries(bytes).unwrap_or(MAT3_IDENTITY);
    let dec = HdrDecoder::new(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("Radiance HDR 头部解析失败: {e}")))?;
    let (w, h) = dec.dimensions();
    let pixel_count = crate::media::decode::validate_decode_dims(w, h, "Radiance HDR")?;
    let rgb_len = pixel_count
        .checked_mul(12)
        .ok_or_else(|| MiaoError::DecodeFailed("Radiance HDR 像素缓冲溢出".into()))?;
    let mut rgb_bytes = vec![0u8; rgb_len];
    dec.read_image(&mut rgb_bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("Radiance HDR 像素解码失败: {e}")))?;

    let need_mat = primaries_mat != MAT3_IDENTITY;
    let one_f16 = f16::from_f32(1.0).to_bits();
    let mut rgba16f = vec![0u16; pixel_count * 4];
    rgba16f
        .par_chunks_exact_mut(4)
        .zip(rgb_bytes.par_chunks_exact(12))
        .for_each(|(dst, src)| {
            let rgb = [
                f32::from_ne_bytes(src[0..4].try_into().unwrap()),
                f32::from_ne_bytes(src[4..8].try_into().unwrap()),
                f32::from_ne_bytes(src[8..12].try_into().unwrap()),
            ];
            let mapped = if need_mat { mul_mat3(&primaries_mat, rgb) } else { rgb };
            write_f16_rgb_opaque(dst, mapped, one_f16);
        });

    Ok(HdrLinearImage {
        width: w,
        height: h,
        kind: HdrKind::SceneLinear,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: 32,
        max_nits: 1000.0,
        profile_label: "Radiance RGBE (Linear)".to_string(),
    })
}

fn parse_radiance_primaries(bytes: &[u8]) -> Option<super::math::Mat3> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]);
    for line in head.lines() {
        if let Some(rest) = line.strip_prefix("PRIMARIES=") {
            let nums: Vec<f32> = rest.split_whitespace().filter_map(|s| s.parse().ok()).collect();
            if nums.len() >= 8 {
                return Some(chromaticities_to_rec709_matrix(nums[..8].try_into().unwrap()));
            }
        }
        if line.is_empty() {
            break;
        }
    }
    None
}

pub fn probe_camera_raw_metadata(ext: &str) -> HdrMetadata {
    HdrMetadata {
        kind: HdrKind::SceneLinear,
        bit_depth: 14,
        profile_label: format!("Camera RAW ({})", ext.to_ascii_uppercase()),
        max_nits: 1000.0,
    }
}

/// 纯 Rust（`rawler`，LGPL-2.1）16-bit 线性相机 RAW 原片解拜耳显影（保留线性高光，输出 scRGB `RGBA16F`）。
pub fn decode_camera_raw_linear(ext: &str, bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let rawsource = RawSource::new_from_slice(bytes);
    let decoder = rawler::get_decoder(&rawsource)
        .map_err(|e| MiaoError::DecodeFailed(format!("相机 RAW 解码器匹配失败 (.{ext}): {e}")))?;
    let rawimage = decoder
        .raw_image(&rawsource, &RawDecodeParams::default(), false)
        .map_err(|e| MiaoError::DecodeFailed(format!("相机 RAW 原始数据解码失败 (.{ext}): {e}")))?;
    let orientation = rawimage.orientation;

    // 跳过 ProcessingStep::SRgb，直出白平衡与色彩矩阵校准后的场景线性 Rec.709 浮点数据
    let develop = RawDevelop::new_with(&[
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::FujiRotate,
        ProcessingStep::CropActiveArea,
        ProcessingStep::WhiteBalance,
        ProcessingStep::Calibrate,
        ProcessingStep::CropDefault,
    ]);
    let intermediate = develop
        .develop_intermediate(&rawimage)
        .map_err(|e| MiaoError::DecodeFailed(format!("相机 RAW 线性显影失败 (.{ext}): {e}")))?;

    let dim = intermediate.dim();
    let src_w = u32::try_from(dim.w).map_err(|_| MiaoError::DecodeFailed("相机 RAW 宽度溢出".into()))?;
    let src_h = u32::try_from(dim.h).map_err(|_| MiaoError::DecodeFailed("相机 RAW 高度溢出".into()))?;
    let pixel_count = crate::media::decode::validate_decode_dims(src_w, src_h, "Camera RAW")?;
    let one_f16 = f16::from_f32(1.0).to_bits();

    let mut rgba16f = vec![0u16; pixel_count * 4];
    match intermediate {
        Intermediate::Monochrome(pix) => {
            rgba16f
                .par_chunks_exact_mut(4)
                .zip(pix.data.par_iter())
                .for_each(|(dst, &v)| {
                    write_f16_rgb_opaque(dst, [v, v, v], one_f16);
                });
        }
        Intermediate::ThreeColor(pix) => {
            rgba16f
                .par_chunks_exact_mut(4)
                .zip(pix.data.par_iter())
                .for_each(|(dst, &rgb)| {
                    write_f16_rgb_opaque(dst, rgb, one_f16);
                });
        }
        Intermediate::FourColor(pix) => {
            rgba16f
                .par_chunks_exact_mut(4)
                .zip(pix.data.par_iter())
                .for_each(|(dst, &c)| {
                    write_f16_rgb_opaque(dst, [c[0], c[1], c[2]], one_f16);
                });
        }
    }

    let (width, height, rgba16f) = apply_raw_orientation(rgba16f, src_w, src_h, orientation);
    Ok(HdrLinearImage {
        width,
        height,
        kind: HdrKind::SceneLinear,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: 16,
        max_nits: 1000.0,
        profile_label: format!("Camera RAW Linear ({})", ext.to_ascii_uppercase()),
    })
}

fn apply_raw_orientation(
    src: Vec<u16>,
    width: u32,
    height: u32,
    orientation: RawOrientation,
) -> (u32, u32, Vec<u16>) {
    let (transpose, flip_x, flip_y) = orientation.to_flips();
    if !transpose && !flip_x && !flip_y {
        return (width, height, src);
    }
    let (w, h) = (width as usize, height as usize);
    let (out_w, out_h) = if transpose { (h, w) } else { (w, h) };
    let mut dst = vec![0u16; w * h * 4];
    for y in 0..h {
        let fy = if flip_y { h - 1 - y } else { y };
        for x in 0..w {
            let fx = if flip_x { w - 1 - x } else { x };
            let (dx, dy) = if transpose { (fy, fx) } else { (fx, fy) };
            let s = (y * w + x) * 4;
            let d = (dy * out_w + dx) * 4;
            dst[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    (out_w as u32, out_h as u32, dst)
}

/// 纯 Rust 极速提取相机 RAW 内嵌的最大高清 JPEG 预览图（支持 Fujifilm RAF 与通用 TIFF-RAW/CR3）。
pub fn extract_raw_embedded_jpeg(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() >= 92 && bytes.starts_with(b"FUJIFILMCCD-RAW ") {
        let off = u32::from_be_bytes(bytes[84..88].try_into().ok()?) as usize;
        let len = u32::from_be_bytes(bytes[88..92].try_into().ok()?) as usize;
        if let Some(end) = off.checked_add(len).filter(|&e| len >= 512 && e <= bytes.len()) {
            if bytes[off..off + 3] == [0xFF, 0xD8, 0xFF] {
                return Some(&bytes[off..end]);
            }
        }
    }

    let limit = bytes.len().min(24 * 1024 * 1024);
    let (mut best, mut pos): (Option<&[u8]>, usize) = (None, 0);
    while pos + 4 < limit {
        if bytes[pos] == 0xFF
            && bytes[pos + 1] == 0xD8
            && bytes[pos + 2] == 0xFF
            && matches!(bytes[pos + 3], 0xE0 | 0xE1 | 0xDB | 0xC0 | 0xC4 | 0xFE)
        {
            let window = &bytes[pos..bytes.len().min(pos + 16 * 1024 * 1024)];
            if let Some(rel_end) = super::ultrahdr::find_jpeg_eoi(window, true) {
                let slice = &window[..rel_end];
                if slice.len() >= 256 && best.is_none_or(|b| slice.len() > b.len()) {
                    best = Some(slice);
                }
                pos += rel_end;
                continue;
            }
        }
        pos += 1;
    }
    best
}
