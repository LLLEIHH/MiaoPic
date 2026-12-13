//! TIFF HDR（16/32/64-bit IEEE 浮点 + 16-bit PQ/HLG ICC）纯 Rust 单遍流式探测与解码。

use std::io::Cursor;

use rayon::prelude::*;
use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::{SampleFormat, Tag};
use tiff::ColorType;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    linearize_transfer, mul_mat3, primaries_to_rec709_matrix, write_f16_rgba, ColorPrimaries,
    TransferFunction, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

fn read_tiff_flags(dec: &mut Decoder<Cursor<&[u8]>>) -> (bool, u8, Option<(ColorPrimaries, TransferFunction)>) {
    let is_float = dec
        .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)
        .ok()
        .flatten()
        .is_some_and(|v| v.first().copied() == Some(SampleFormat::IEEEFP.to_u16()));
    let bits = dec
        .find_tag_unsigned_vec::<u16>(Tag::BitsPerSample)
        .ok()
        .flatten()
        .and_then(|v| v.first().copied())
        .unwrap_or(8) as u8;
    let hdr_icc = dec
        .find_tag_unsigned_vec::<u8>(Tag::Unknown(34675))
        .ok()
        .flatten()
        .and_then(|icc| super::detect_hdr_from_icc_profile(&icc))
        .map(|c| (c.primaries, c.transfer));
    (is_float, bits, hdr_icc)
}

/// 快速探测 TIFF 是否为 HDR（浮点样本或 PQ/HLG ICC）。
pub fn probe_tiff_hdr(bytes: &[u8]) -> Option<HdrMetadata> {
    let mut dec = Decoder::new(Cursor::new(bytes)).ok()?;
    let (is_float, bits, hdr_icc) = read_tiff_flags(&mut dec);
    if is_float {
        return Some(HdrMetadata {
            kind: HdrKind::SceneLinear,
            bit_depth: bits.max(16),
            profile_label: format!("Linear Float TIFF ({bits}F)"),
            max_nits: 1000.0,
        });
    }
    let (primaries, transfer) = hdr_icc?;
    let kind = match transfer {
        TransferFunction::Pq => HdrKind::DisplayPQ,
        TransferFunction::Hlg => HdrKind::DisplayHLG,
        _ => HdrKind::SceneLinear,
    };
    Some(HdrMetadata {
        kind,
        bit_depth: bits.max(16),
        profile_label: format!("TIFF ({} {})", primaries.label(), transfer.label()),
        max_nits: 1000.0,
    })
}

/// 纯 Rust 单遍流式解码 HDR TIFF 为线性 scRGB `RGBA16F`；非 HDR TIFF 返回 `Ok(None)`。
pub fn decode_tiff_hdr(bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    let mut limits = tiff::decoder::Limits::default();
    limits.decoding_buffer_size = crate::media::decode::MAX_DECODE_ALLOC_BYTES;
    limits.intermediate_buffer_size = crate::media::decode::MAX_DECODE_ALLOC_BYTES;
    let mut dec = Decoder::new(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 头部解析失败: {e}")))?
        .with_limits(limits);

    let (is_float, _, hdr_icc) = read_tiff_flags(&mut dec);
    if !is_float && hdr_icc.is_none() {
        return Ok(None);
    }
    let (w, h) = dec
        .dimensions()
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 尺寸读取失败: {e}")))?;
    let orient = dec
        .find_tag_unsigned::<u16>(Tag::Orientation)
        .ok()
        .flatten()
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1);
    decode_tiff_hdr_with_decoder(dec, w, h, is_float, hdr_icc, orient)
}

/// 复用已打开的 `tiff::decoder::Decoder` 与已解析标志位执行 HDR TIFF 解码（避免重复打开 TIFF 解码器）。
pub(crate) fn decode_tiff_hdr_with_decoder(
    mut dec: Decoder<Cursor<&[u8]>>,
    w: u32,
    h: u32,
    is_float: bool,
    hdr_icc: Option<(ColorPrimaries, TransferFunction)>,
    orient: u16,
) -> MiaoResult<Option<HdrLinearImage>> {
    if !is_float && hdr_icc.is_none() {
        return Ok(None);
    }

    let color_type = dec
        .colortype()
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 色彩类型读取失败: {e}")))?;
    let pixel_count = crate::media::decode::validate_decode_dims(w, h, "HDR TIFF")?;

    let channels = match color_type {
        ColorType::RGB(_) => 3,
        ColorType::RGBA(_) => 4,
        ColorType::Gray(_) => 1,
        ColorType::GrayA(_) => 2,
        other => {
            return Err(MiaoError::DecodeFailed(format!(
                "HDR TIFF 色彩模式 {other:?} 暂不支持原生 HDR 解码"
            )));
        }
    };
    let decoded = dec
        .read_image()
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 像素解码失败: {e}")))?;

    let (bit_depth, is_linear_float) = match &decoded {
        DecodingResult::F32(_) | DecodingResult::F64(_) => (32u8, true),
        DecodingResult::F16(_) => (16u8, true),
        DecodingResult::U16(_) => (16u8, false),
        DecodingResult::U8(_) => (8u8, false),
        _ => return Err(MiaoError::DecodeFailed("TIFF 样本格式暂不支持原生 HDR 解码".into())),
    };

    let (kind, profile_label, primaries, transfer) = if is_linear_float {
        let p = hdr_icc.map(|(p, _)| p).unwrap_or(ColorPrimaries::Bt709);
        (HdrKind::SceneLinear, format!("Linear Float TIFF ({bit_depth}F)"), p, TransferFunction::Linear)
    } else if let Some((primaries, transfer)) = hdr_icc {
        let kind = match transfer {
            TransferFunction::Pq => HdrKind::DisplayPQ,
            TransferFunction::Hlg => HdrKind::DisplayHLG,
            _ => HdrKind::SceneLinear,
        };
        (kind, format!("TIFF ({} {})", primaries.label(), transfer.label()), primaries, transfer)
    } else {
        return Ok(None);
    };

    let mat = primaries_to_rec709_matrix(primaries);
    let need_mat = mat != MAT3_IDENTITY;
    let mut rgba16f = vec![0u16; pixel_count * 4];
    match decoded {
        DecodingResult::F32(b) => stream_to_rgba16f(&b, channels, pixel_count, &mut rgba16f, primaries, transfer, &mat, need_mat, |v| v),
        DecodingResult::F16(b) => stream_to_rgba16f(&b, channels, pixel_count, &mut rgba16f, primaries, transfer, &mat, need_mat, |v| v.to_f32()),
        DecodingResult::F64(b) => stream_to_rgba16f(&b, channels, pixel_count, &mut rgba16f, primaries, transfer, &mat, need_mat, |v| v as f32),
        DecodingResult::U16(b) => stream_to_rgba16f(&b, channels, pixel_count, &mut rgba16f, primaries, transfer, &mat, need_mat, |v| f32::from(v) / 65535.0),
        DecodingResult::U8(b) => stream_to_rgba16f(&b, channels, pixel_count, &mut rgba16f, primaries, transfer, &mat, need_mat, |v| f32::from(v) / 255.0),
        _ => unreachable!(),
    }

    let (rgba16f, out_w, out_h) = crate::media::decode::orient_interleaved(rgba16f, w, h, 4, orient);

    Ok(Some(HdrLinearImage {
        width: out_w,
        height: out_h,
        kind,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth,
        max_nits: 1000.0,
        profile_label,
    }))
}

#[allow(clippy::too_many_arguments)]
fn stream_to_rgba16f<T: Copy + Sync, F: Fn(T) -> f32 + Sync>(
    src: &[T],
    channels: usize,
    pixel_count: usize,
    dst: &mut [u16],
    primaries: ColorPrimaries,
    transfer: TransferFunction,
    mat: &[[f32; 3]; 3],
    need_mat: bool,
    conv: F,
) {
    let n = pixel_count.min(src.len() / channels);
    dst[..n * 4].par_chunks_exact_mut(4).enumerate().for_each(|(i, out_px)| {
        let s = i * channels;
        let (rgb, a) = match channels {
            1 => ([conv(src[s]); 3], 1.0f32),
            2 => ([conv(src[s]); 3], conv(src[s + 1])),
            3 => ([conv(src[s]), conv(src[s + 1]), conv(src[s + 2])], 1.0f32),
            _ => ([conv(src[s]), conv(src[s + 1]), conv(src[s + 2])], conv(src[s + 3])),
        };
        let lin = match transfer {
            TransferFunction::Pq | TransferFunction::Hlg => linearize_transfer(rgb, transfer, primaries),
            _ => rgb,
        };
        let mapped = if need_mat { mul_mat3(mat, lin) } else { lin };
        write_f16_rgba(out_px, mapped, a);
    });
}
