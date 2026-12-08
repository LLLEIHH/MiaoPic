//! TIFF HDR（16/32-bit IEEE 浮点 + 16-bit PQ/HLG ICC）纯 Rust 探测与解码。
//!
//! 解决 `image::decode().to_rgba8()` 对浮点 TIFF 粗暴截断 `> 1.0` 高光的问题：
//! - `SampleFormat = IEEEFP (3)` 的 16F / 32F / 64F TIFF 直接输出为 `HdrKind::SceneLinear`；
//! - 16-bit 整数 TIFF 若携带 PQ / HLG ICC Profile，按对应 EOTF + 广色域矩阵归一化至 scRGB；
//! - 普通 8/16-bit SDR TIFF 返回 `Ok(None)` 走常规快路径；
//! - 复杂压缩（LogLuv / JPEG-in-TIFF / BigTIFF 等）失败时由 `Router` 回落 Tier 2 ImageMagick。

use std::io::Cursor;

use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::{SampleFormat, Tag};
use tiff::ColorType;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    hlg_rgb_to_scrgb, mul_mat3, pack_rgba16f, pq_eotf_to_scrgb, primaries_to_rec709_matrix,
    ColorPrimaries, TransferFunction, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

const MAX_TIFF_HDR_DIM: u32 = 16_384;
const MAX_TIFF_HDR_PIXELS: usize = 100_000_000;

/// 快速探测 TIFF 是否为 HDR（浮点样本或 PQ/HLG ICC）。
pub fn probe_tiff_hdr(bytes: &[u8]) -> Option<HdrMetadata> {
    let mut dec = Decoder::new(Cursor::new(bytes)).ok()?;
    let sample_fmt = dec
        .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)
        .ok()
        .flatten();
    let is_float = sample_fmt
        .as_deref()
        .is_some_and(|v| v.first().copied() == Some(SampleFormat::IEEEFP.to_u16()));
    let bits = dec
        .find_tag_unsigned_vec::<u16>(Tag::BitsPerSample)
        .ok()
        .flatten()
        .and_then(|v| v.first().copied())
        .unwrap_or(8) as u8;

    if is_float {
        return Some(HdrMetadata {
            kind: HdrKind::SceneLinear,
            bit_depth: bits.max(16),
            profile_label: format!("Linear Float TIFF ({bits}F)"),
            max_nits: 1000.0,
        });
    }

    if let Some((primaries, transfer)) = inspect_tiff_hdr_icc(&mut dec) {
        let kind = match transfer {
            TransferFunction::Pq => HdrKind::DisplayPQ,
            TransferFunction::Hlg => HdrKind::DisplayHLG,
            _ => HdrKind::SceneLinear,
        };
        return Some(HdrMetadata {
            kind,
            bit_depth: bits.max(16),
            profile_label: format!("TIFF ({} {})", primaries.label(), transfer.label()),
            max_nits: 1000.0,
        });
    }
    None
}

/// 纯 Rust 解码 HDR TIFF 为线性 scRGB `RGBA16F`；非 HDR TIFF 返回 `Ok(None)`。
pub fn decode_tiff_hdr(bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    let mut dec = Decoder::new(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 头部解析失败: {e}")))?;

    let sample_fmt = dec
        .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)
        .ok()
        .flatten();
    let is_float = sample_fmt
        .as_deref()
        .is_some_and(|v| v.first().copied() == Some(SampleFormat::IEEEFP.to_u16()));
    let hdr_icc = inspect_tiff_hdr_icc(&mut dec);

    if !is_float && hdr_icc.is_none() {
        return Ok(None);
    }

    let (w, h) = dec
        .dimensions()
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 尺寸读取失败: {e}")))?;
    let color_type = dec
        .colortype()
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 色彩类型读取失败: {e}")))?;
    let pixel_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| MiaoError::DecodeFailed("TIFF 尺寸溢出".into()))?;
    if pixel_count == 0
        || pixel_count > MAX_TIFF_HDR_PIXELS
        || w > MAX_TIFF_HDR_DIM
        || h > MAX_TIFF_HDR_DIM
    {
        return Err(MiaoError::DecodeFailed(format!(
            "HDR TIFF 尺寸非法或超限：{w}×{h}（上限 {MAX_TIFF_HDR_DIM}×{MAX_TIFF_HDR_DIM} / {MAX_TIFF_HDR_PIXELS} 像素）"
        )));
    }
    let total_floats = pixel_count
        .checked_mul(4)
        .ok_or_else(|| MiaoError::DecodeFailed("HDR TIFF 像素缓冲溢出".into()))?;

    let decoded = dec
        .read_image()
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 像素解码失败: {e}")))?;

    let channels = match color_type {
        ColorType::RGB(_) => 3usize,
        ColorType::RGBA(_) => 4usize,
        ColorType::Gray(_) => 1usize,
        ColorType::GrayA(_) => 2usize,
        other => {
            return Err(MiaoError::DecodeFailed(format!(
                "HDR TIFF 色彩模式 {other:?} 交由 Tier 2 ImageMagick 解码"
            )));
        }
    };

    let mut rgba_f32 = vec![0.0f32; total_floats];
    let (bit_depth, is_linear_float) = match decoded {
        DecodingResult::F32(buf) => {
            fill_rgba_f32(&buf, channels, pixel_count, &mut rgba_f32, |v| v);
            (32u8, true)
        }
        DecodingResult::F16(buf) => {
            fill_rgba_f32(&buf, channels, pixel_count, &mut rgba_f32, |v| v.to_f32());
            (16u8, true)
        }
        DecodingResult::F64(buf) => {
            fill_rgba_f32(&buf, channels, pixel_count, &mut rgba_f32, |v| v as f32);
            (32u8, true)
        }
        DecodingResult::U16(buf) => {
            fill_rgba_f32(&buf, channels, pixel_count, &mut rgba_f32, |v| {
                f32::from(v) / 65535.0
            });
            (16u8, false)
        }
        DecodingResult::U8(buf) => {
            fill_rgba_f32(&buf, channels, pixel_count, &mut rgba_f32, |v| {
                f32::from(v) / 255.0
            });
            (8u8, false)
        }
        _ => {
            return Err(MiaoError::DecodeFailed(
                "TIFF 样本格式不受 Tier 1 HDR 支持，交由 Tier 2 解码".into(),
            ));
        }
    };

    let (kind, profile_label) = if is_linear_float {
        if let Some((primaries, _)) = hdr_icc {
            let mat = primaries_to_rec709_matrix(primaries);
            if mat != MAT3_IDENTITY {
                for px in rgba_f32.chunks_exact_mut(4) {
                    let mapped = mul_mat3(&mat, [px[0], px[1], px[2]]);
                    px[0] = mapped[0];
                    px[1] = mapped[1];
                    px[2] = mapped[2];
                }
            }
        }
        (
            HdrKind::SceneLinear,
            format!("Linear Float TIFF ({bit_depth}F)"),
        )
    } else if let Some((primaries, transfer)) = hdr_icc {
        let mat = primaries_to_rec709_matrix(primaries);
        for px in rgba_f32.chunks_exact_mut(4) {
            let lin = match transfer {
                TransferFunction::Pq => [
                    pq_eotf_to_scrgb(px[0]),
                    pq_eotf_to_scrgb(px[1]),
                    pq_eotf_to_scrgb(px[2]),
                ],
                TransferFunction::Hlg => hlg_rgb_to_scrgb([px[0], px[1], px[2]], primaries),
                _ => [px[0], px[1], px[2]],
            };
            let mapped = if mat != MAT3_IDENTITY {
                mul_mat3(&mat, lin)
            } else {
                lin
            };
            px[0] = mapped[0];
            px[1] = mapped[1];
            px[2] = mapped[2];
        }
        let kind = match transfer {
            TransferFunction::Pq => HdrKind::DisplayPQ,
            TransferFunction::Hlg => HdrKind::DisplayHLG,
            _ => HdrKind::SceneLinear,
        };
        (
            kind,
            format!("TIFF ({} {})", primaries.label(), transfer.label()),
        )
    } else {
        return Ok(None);
    };

    Ok(Some(HdrLinearImage {
        width: w,
        height: h,
        kind,
        rgba16f: pack_rgba16f(&rgba_f32),
        bit_depth,
        max_nits: 1000.0,
        profile_label,
    }))
}

fn fill_rgba_f32<T: Copy, F: Fn(T) -> f32>(
    src: &[T],
    channels: usize,
    pixel_count: usize,
    dst: &mut [f32],
    conv: F,
) {
    let available = src.len() / channels;
    let n = pixel_count.min(available);
    for i in 0..n {
        let s = i * channels;
        let d = i * 4;
        match channels {
            1 => {
                let g = conv(src[s]);
                dst[d] = g;
                dst[d + 1] = g;
                dst[d + 2] = g;
                dst[d + 3] = 1.0;
            }
            2 => {
                let g = conv(src[s]);
                dst[d] = g;
                dst[d + 1] = g;
                dst[d + 2] = g;
                dst[d + 3] = conv(src[s + 1]);
            }
            3 => {
                dst[d] = conv(src[s]);
                dst[d + 1] = conv(src[s + 1]);
                dst[d + 2] = conv(src[s + 2]);
                dst[d + 3] = 1.0;
            }
            _ => {
                dst[d] = conv(src[s]);
                dst[d + 1] = conv(src[s + 1]);
                dst[d + 2] = conv(src[s + 2]);
                dst[d + 3] = conv(src[s + 3]);
            }
        }
    }
}

fn inspect_tiff_hdr_icc(
    dec: &mut Decoder<Cursor<&[u8]>>,
) -> Option<(ColorPrimaries, TransferFunction)> {
    let icc_bytes = dec
        .find_tag_unsigned_vec::<u8>(Tag::Unknown(34675))
        .ok()
        .flatten()?;
    let cicp = super::detect_hdr_from_icc_profile(&icc_bytes)?;
    Some((cicp.primaries, cicp.transfer))
}
