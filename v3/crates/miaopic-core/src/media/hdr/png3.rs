//! PNG 3rd Edition（`cICP` / `mDCV` / `cLLI` + 16-bit）纯 Rust HDR 探测与解码。
//!
//! 遵循 W3C PNG 3rd Edition 规范：
//! - 优先解析 `cICP` 块（`Transfer == 16` PQ ST 2084、`Transfer == 18` HLG、`Transfer == 8` Linear）；
//! - 同时读取 `mDCV` / `cLLI` 获取真实内容峰白亮度 `max_nits`（用于 BT.2390 精确映射）；
//! - 对未写 `cICP` 但内嵌 PQ / HLG ICC Profile 的高位深 PNG，额外识别 ICC 描述并按对应 EOTF 解码。

use std::io::Cursor;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    hlg_rgb_to_scrgb, mul_mat3, pack_rgba16f, pq_eotf_to_scrgb, primaries_to_rec709_matrix,
    srgb_to_linear, Cicp, ColorPrimaries, TransferFunction, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

/// 仅解析 PNG 头部与辅助块（不解压 IDAT），快速判断是否为 HDR PNG 3rd Edition。
pub fn probe_png_hdr(bytes: &[u8]) -> Option<HdrMetadata> {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let reader = decoder.read_info().ok()?;
    let info = reader.info();
    let bit_depth = info.bit_depth as u8;
    let cicp = extract_cicp(info)?;
    if !cicp.is_hdr() {
        return None;
    }
    let kind = kind_from_transfer(cicp.transfer);
    let max_nits = extract_max_nits(info, kind);
    Some(HdrMetadata {
        kind,
        bit_depth,
        profile_label: format!("PNG 3rd ({})", cicp.profile_label()),
        max_nits,
    })
}

/// 解码 HDR PNG 3rd Edition 为线性 scRGB `RGBA16F`。
///
/// 若 PNG 为常规 SDR（无 HDR `cICP`/ICC），返回 `Ok(None)` 让调用方走常规快路径。
pub fn decode_png_hdr(bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 头部解析失败: {e}")))?;

    let (cicp, kind, max_nits, bit_depth, color_type, width, height) = {
        let info = reader.info();
        let Some(cicp) = extract_cicp(info) else {
            return Ok(None);
        };
        if !cicp.is_hdr() {
            return Ok(None);
        }
        let kind = kind_from_transfer(cicp.transfer);
        let max_nits = extract_max_nits(info, kind);
        (
            cicp,
            kind,
            max_nits,
            info.bit_depth as u8,
            info.color_type,
            info.width,
            info.height,
        )
    };

    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| MiaoError::DecodeFailed("PNG 输出缓冲溢出".into()))?;
    let mut raw = vec![0u8; buf_len];
    let frame = reader
        .next_frame(&mut raw)
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 像素解码失败: {e}")))?;
    let data = &raw[..frame.buffer_size()];

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| MiaoError::DecodeFailed("PNG 尺寸溢出".into()))?;
    let mut rgba_f32 = vec![0.0f32; pixel_count * 4];
    let is_16bit = frame.bit_depth == png::BitDepth::Sixteen;
    let mat = primaries_to_rec709_matrix(cicp.primaries);

    for i in 0..pixel_count {
        let (r_n, g_n, b_n, a_n) = read_normalized_pixel(data, i, color_type, is_16bit);
        let linear_src = match cicp.transfer {
            TransferFunction::Pq => [
                pq_eotf_to_scrgb(r_n),
                pq_eotf_to_scrgb(g_n),
                pq_eotf_to_scrgb(b_n),
            ],
            TransferFunction::Hlg => hlg_rgb_to_scrgb([r_n, g_n, b_n], cicp.primaries),
            TransferFunction::Linear => [r_n, g_n, b_n],
            _ => [srgb_to_linear(r_n), srgb_to_linear(g_n), srgb_to_linear(b_n)],
        };
        let mapped = if mat != MAT3_IDENTITY {
            mul_mat3(&mat, linear_src)
        } else {
            linear_src
        };
        let dst = i * 4;
        rgba_f32[dst] = mapped[0];
        rgba_f32[dst + 1] = mapped[1];
        rgba_f32[dst + 2] = mapped[2];
        rgba_f32[dst + 3] = a_n;
    }

    Ok(Some(HdrLinearImage {
        width,
        height,
        kind,
        rgba16f: pack_rgba16f(&rgba_f32),
        bit_depth,
        max_nits,
        profile_label: format!("PNG 3rd ({})", cicp.profile_label()),
    }))
}

fn kind_from_transfer(tf: TransferFunction) -> HdrKind {
    match tf {
        TransferFunction::Pq => HdrKind::DisplayPQ,
        TransferFunction::Hlg => HdrKind::DisplayHLG,
        TransferFunction::Linear => HdrKind::SceneLinear,
        _ => HdrKind::None,
    }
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
    // 兜底：部分工具（如旧版 PS/ImageMagick）写 HDR ICC 而未写 cICP
    if let Some(icc) = &info.icc_profile {
        let lower = String::from_utf8_lossy(icc).to_ascii_lowercase();
        let transfer = if lower.contains("2084") || lower.contains("pq") {
            TransferFunction::Pq
        } else if lower.contains("hlg") || lower.contains("b67") {
            TransferFunction::Hlg
        } else {
            return None;
        };
        let primaries = if lower.contains("2020") || lower.contains("2100") {
            ColorPrimaries::Bt2020
        } else if lower.contains("p3") {
            ColorPrimaries::DisplayP3
        } else {
            ColorPrimaries::Bt709
        };
        return Some(Cicp {
            primaries,
            transfer,
            matrix_coeffs: 0,
            full_range: true,
        });
    }
    None
}

fn extract_max_nits(info: &png::Info<'_>, kind: HdrKind) -> f32 {
    if let Some(clli) = info.content_light_level {
        // PNG 3rd Edition cLLI 单位为 0.0001 cd/m²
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
    match kind {
        HdrKind::DisplayPQ => 1000.0,
        HdrKind::DisplayHLG => 1000.0,
        _ => 1000.0,
    }
}

#[inline]
fn read_normalized_pixel(
    data: &[u8],
    pixel_idx: usize,
    color_type: png::ColorType,
    is_16bit: bool,
) -> (f32, f32, f32, f32) {
    let read_ch = |offset: usize| -> f32 {
        if is_16bit {
            let b = offset * 2;
            if b + 1 >= data.len() {
                return 0.0;
            }
            f32::from(u16::from_be_bytes([data[b], data[b + 1]])) / 65535.0
        } else {
            if offset >= data.len() {
                return 0.0;
            }
            f32::from(data[offset]) / 255.0
        }
    };

    match color_type {
        png::ColorType::Rgb => {
            let base = pixel_idx * 3;
            (read_ch(base), read_ch(base + 1), read_ch(base + 2), 1.0)
        }
        png::ColorType::Rgba => {
            let base = pixel_idx * 4;
            (
                read_ch(base),
                read_ch(base + 1),
                read_ch(base + 2),
                read_ch(base + 3),
            )
        }
        png::ColorType::Grayscale => {
            let g = read_ch(pixel_idx);
            (g, g, g, 1.0)
        }
        png::ColorType::GrayscaleAlpha => {
            let base = pixel_idx * 2;
            let g = read_ch(base);
            (g, g, g, read_ch(base + 1))
        }
        png::ColorType::Indexed => (0.0, 0.0, 0.0, 1.0),
    }
}
