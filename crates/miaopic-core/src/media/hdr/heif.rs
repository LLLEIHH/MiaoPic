//! HEIF / HEIC（`.heic` / `.heif` / `.hif`）系统级解码后端（Windows WIC 系统库例外，零 H.265 专利代码打包）。
//!
//! - 在 Windows 平台复用现有 [super::jxr::wic] COM 通道直接调用系统已安装的 HEIF/HEVC 扩展，
//!   遵循 GPL-3.0 第 1 条 System Libraries 例外，同时结合 `isobmff::probe_isobmff` 精确还原
//!   10-bit PQ/HLG HDR、Display P3 / BT.2020 广色域与内嵌 ICC；
//! - 非 Windows 或系统未安装 HEIF 扩展时返回友好提示，仍可由用户可选 L3 插件接管。

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::DecodedImage;

#[cfg(windows)]
use rayon::prelude::*;

#[cfg(windows)]
use super::avif::{rgba16_to_linear_scrgb, rgba8_to_linear_scrgb};
#[cfg(windows)]
use super::isobmff;
#[cfg(windows)]
use super::math::{
    linear_to_srgb, linearize_transfer, mul_mat3, primaries_to_rec709_matrix, soft_gamut_compress,
    Cicp, ColorPrimaries,
};
use super::{HdrLinearImage, ToneMapOperator};
#[cfg(windows)]
use super::{HdrKind, LinearColorSpace};

/// 通过 Windows 系统 WIC 解码 HDR / 广色域 / 深色深 HEIF/HEIC 为线性 scRGB `RGBA16F`；
/// 普通 8-bit sRGB 返回 `Ok(None)` 走轻量路径避免重复解码。
#[cfg(windows)]
pub fn decode_heif_hdr(bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    let probe = isobmff::probe_isobmff(bytes);
    let cicp = probe.cicp.unwrap_or_else(|| Cicp::from_raw(1, 13, 1, true));
    let is_wide_gamut = matches!(cicp.primaries, ColorPrimaries::DisplayP3 | ColorPrimaries::Bt2020);
    if !cicp.is_hdr() && !probe.has_gain_map && !is_wide_gamut && probe.bit_depth > 0 && probe.bit_depth <= 8 {
        return Ok(None);
    }

    let (width, height, rgba16f, bit_depth) = match super::jxr::wic::decode_wic_rgba16(bytes) {
        Ok((w, h, samples16)) => {
            let buf = rgba16_to_linear_scrgb(&samples16, w, h, cicp);
            (w, h, buf, if probe.bit_depth >= 10 { probe.bit_depth } else { 10 })
        }
        Err(err16) => {
            let (w, h, rgba8) = super::jxr::wic::decode_wic_rgba8(bytes).map_err(|_| {
                MiaoError::UnsupportedFormat(format!(
                    "HEIF/HEIC 解码失败（请确认 Windows 已安装 HEIF/HEVC 图像扩展，或安装 L3 HEIF 插件）: {err16}"
                ))
            })?;
            let buf = rgba8_to_linear_scrgb(&rgba8, w, h, cicp, probe.icc_profile.as_deref());
            (w, h, buf, if probe.bit_depth > 0 { probe.bit_depth } else { 8 })
        }
    };

    let kind = if cicp.is_hdr() {
        HdrKind::from_transfer(cicp.transfer)
    } else if probe.has_gain_map {
        HdrKind::GainMap
    } else {
        HdrKind::None
    };
    let max_nits = if kind.is_hdr() {
        if probe.max_nits > 203.0 { probe.max_nits } else { 1000.0 }
    } else {
        203.0
    };
    let profile_label = if cicp.is_hdr() || is_wide_gamut {
        format!("HEIF/HEIC ({})", cicp.profile_label())
    } else if probe.icc_profile.is_some() {
        "HEIF/HEIC (ICC)".to_string()
    } else {
        "HEIF/HEIC (sRGB)".to_string()
    };

    Ok(Some(HdrLinearImage {
        width,
        height,
        kind,
        color_space: LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth,
        max_nits,
        profile_label,
    }))
}

#[cfg(not(windows))]
pub fn decode_heif_hdr(_bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    Err(MiaoError::UnsupportedFormat(
        "当前平台需要安装 L3 原生编解码插件才能 HDR 预览 .heic/.heif".into(),
    ))
}

/// 通过 Windows 系统 WIC 解码 HEIF/HEIC 为 8-bit sRGB `DecodedImage`（含延迟 ICC；HDR 自动色调映射）。
#[cfg(windows)]
pub fn decode_heif_srgb8_with_icc(
    bytes: &[u8],
    hdr_op: ToneMapOperator,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let probe = isobmff::probe_isobmff(bytes);
    let cicp = probe.cicp.unwrap_or_else(|| Cicp::from_raw(1, 13, 1, true));
    if cicp.is_hdr() {
        let hdr_img = decode_heif_hdr(bytes)?
            .ok_or_else(|| MiaoError::DecodeFailed("HEIF/HEIC HDR 解码返回空图像".into()))?;
        let sdr = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
        let (nw, nh) = (sdr.width, sdr.height);
        return Ok((sdr, nw, nh, None));
    }

    let (w, h, mut rgba) = super::jxr::wic::decode_wic_rgba8(bytes).map_err(|err| {
        MiaoError::UnsupportedFormat(format!(
            "HEIF/HEIC 解码失败（请确认 Windows 已安装 HEIF/HEVC 图像扩展，或安装 L3 HEIF 插件）: {err}"
        ))
    })?;
    let has_alpha = rgba.chunks_exact(4).any(|p| p[3] < 255);

    if probe.icc_profile.is_none() && matches!(cicp.primaries, ColorPrimaries::DisplayP3 | ColorPrimaries::Bt2020) {
        let mat = primaries_to_rec709_matrix(cicp.primaries);
        rgba.par_chunks_mut(4096 * 4).for_each(|chunk| {
            for px in chunk.chunks_exact_mut(4) {
                let norm = [
                    f32::from(px[0]) / 255.0,
                    f32::from(px[1]) / 255.0,
                    f32::from(px[2]) / 255.0,
                ];
                let lin = linearize_transfer(norm, cicp.transfer, cicp.primaries);
                let mapped = soft_gamut_compress(mul_mat3(&mat, lin));
                px[0] = (linear_to_srgb(mapped[0]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                px[1] = (linear_to_srgb(mapped[1]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                px[2] = (linear_to_srgb(mapped[2]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        });
        let img = DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?;
        return Ok((img, w, h, None));
    }

    let img = DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?;
    Ok((img, w, h, probe.icc_profile))
}

#[cfg(not(windows))]
pub fn decode_heif_srgb8_with_icc(
    _bytes: &[u8],
    _hdr_op: ToneMapOperator,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    Err(MiaoError::UnsupportedFormat(
        "格式 .heic 需要安装对应 L3 原生编解码插件才能预览".into(),
    ))
}
