//! PNG 3rd Edition（`cICP` / `mDCV` / `cLLI` + 16-bit / HDR ICC）纯 Rust 探测与解码。

use std::io::Cursor;

use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    linearize_transfer, mul_mat3, pq_u16_to_scrgb_lut, primaries_to_rec709_matrix, write_f16_rgba,
    Cicp, TransferFunction, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

/// 仅解析 PNG 头部与辅助块（不解压 IDAT），快速判断是否为 HDR PNG 3rd Edition。
pub fn probe_png_hdr(bytes: &[u8]) -> Option<HdrMetadata> {
    let reader = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
    let info = reader.info();
    let cicp = extract_cicp(info).filter(|c| c.is_hdr())?;
    let kind = HdrKind::from_transfer(cicp.transfer);
    Some(HdrMetadata {
        kind,
        bit_depth: info.bit_depth as u8,
        profile_label: format!("PNG 3rd ({})", cicp.profile_label()),
        max_nits: extract_max_nits(info),
    })
}

/// 解码 HDR PNG 3rd Edition 为线性 scRGB `RGBA16F`；普通 SDR 返回 `Ok(None)`。
pub fn decode_png_hdr(bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 头部解析失败: {e}")))?;

    let (cicp, kind, max_nits, bit_depth, width, height) = {
        let info = reader.info();
        let Some(cicp) = extract_cicp(info).filter(|c| c.is_hdr()) else {
            return Ok(None);
        };
        (
            cicp,
            HdrKind::from_transfer(cicp.transfer),
            extract_max_nits(info),
            info.bit_depth as u8,
            info.width,
            info.height,
        )
    };

    let pixel_count = crate::media::decode::validate_decode_dims(width, height, "HDR PNG")?;
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| MiaoError::DecodeFailed("PNG 输出缓冲溢出".into()))?;
    if buf_len > crate::media::decode::MAX_DECODE_ALLOC_BYTES {
        return Err(MiaoError::DecodeFailed(format!("HDR PNG 输出缓冲超限：{buf_len}")));
    }
    let mut raw = vec![0u8; buf_len];
    let frame = reader
        .next_frame(&mut raw)
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 像素解码失败: {e}")))?;
    let data = &raw[..frame.buffer_size()];
    let (color_type, is_16bit) = (frame.color_type, frame.bit_depth == png::BitDepth::Sixteen);
    let mat = primaries_to_rec709_matrix(cicp.primaries);
    let need_mat = mat != MAT3_IDENTITY;
    let pq_lut = (cicp.transfer == TransferFunction::Pq).then(pq_u16_to_scrgb_lut);

    let mut rgba16f = vec![0u16; pixel_count * 4];
    const CHUNK_PX: usize = 4096;
    rgba16f
        .par_chunks_mut(CHUNK_PX * 4)
        .enumerate()
        .for_each(|(chunk_idx, out_slice)| {
            let start_px = chunk_idx * CHUNK_PX;
            for (local_i, dst_px) in out_slice.chunks_exact_mut(4).enumerate() {
                let (r_u16, g_u16, b_u16, a_n) =
                    read_png_pixel_u16(data, start_px + local_i, color_type, is_16bit);
                let linear_src = if let Some(lut) = pq_lut {
                    [lut[r_u16 as usize], lut[g_u16 as usize], lut[b_u16 as usize]]
                } else {
                    let norm = [
                        f32::from(r_u16) / 65535.0,
                        f32::from(g_u16) / 65535.0,
                        f32::from(b_u16) / 65535.0,
                    ];
                    linearize_transfer(norm, cicp.transfer, cicp.primaries)
                };
                let mapped = if need_mat { mul_mat3(&mat, linear_src) } else { linear_src };
                write_f16_rgba(dst_px, mapped, a_n);
            }
        });

    Ok(Some(HdrLinearImage {
        width,
        height,
        kind,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth,
        max_nits,
        profile_label: format!("PNG 3rd ({})", cicp.profile_label()),
    }))
}

fn extract_cicp(info: &png::Info<'_>) -> Option<Cicp> {
    if let Some(c) = info.coding_independent_code_points {
        return Some(Cicp::from_raw(
            c.color_primaries,
            c.transfer_function,
            c.matrix_coefficients,
            c.is_video_full_range_image,
        ));
    }
    info.icc_profile
        .as_deref()
        .and_then(super::detect_hdr_from_icc_profile)
}

fn extract_max_nits(info: &png::Info<'_>) -> f32 {
    if let Some(clli) = info.content_light_level {
        let nits = (clli.max_content_light_level as f32) / 10_000.0;
        if nits > 203.0 {
            return nits.min(10_000.0);
        }
    }
    if let Some(mdcv) = info.mastering_display_color_volume {
        let nits = (mdcv.max_luminance as f32) / 10_000.0;
        if nits > 203.0 {
            return nits.min(10_000.0);
        }
    }
    1000.0
}

#[inline]
fn read_png_pixel_u16(
    data: &[u8],
    pixel_idx: usize,
    color_type: png::ColorType,
    is_16bit: bool,
) -> (u16, u16, u16, f32) {
    let rd = |offset: usize, default_u16: u16| -> u16 {
        if is_16bit {
            let b = offset * 2;
            data.get(b..b + 2).map_or(default_u16, |s| u16::from_be_bytes([s[0], s[1]]))
        } else {
            // 255 * 257 == 65535，8-bit 无损映射到 16-bit 标度
            data.get(offset).map_or(default_u16, |&v| u16::from(v) * 257)
        }
    };
    match color_type {
        png::ColorType::Rgb => {
            let b = pixel_idx * 3;
            (rd(b, 0), rd(b + 1, 0), rd(b + 2, 0), 1.0)
        }
        png::ColorType::Rgba => {
            let b = pixel_idx * 4;
            (rd(b, 0), rd(b + 1, 0), rd(b + 2, 0), f32::from(rd(b + 3, 65535)) / 65535.0)
        }
        png::ColorType::Grayscale => {
            let g = rd(pixel_idx, 0);
            (g, g, g, 1.0)
        }
        png::ColorType::GrayscaleAlpha => {
            let b = pixel_idx * 2;
            let g = rd(b, 0);
            (g, g, g, f32::from(rd(b + 1, 65535)) / 65535.0)
        }
        png::ColorType::Indexed => (0, 0, 0, 1.0),
    }
}
