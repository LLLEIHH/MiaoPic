//! 纯 Rust JPEG XL（`.jxl`，基于 `jxl-oxide` + `moxcms` + `rayon`）HDR / 广色域 / SDR 解码管线。
//!
//! - 同时支持裸码流（`0xFF 0x0A`）与 ISOBMFF 容器封装（`0x0000000C "JXL "`）；
//! - 完整支持 PQ / HLG / 线性浮点 HDR、Display P3 / BT.2020 广色域、内嵌 ICC 与 CMYK JXL；
//! - `jxl-oxide` 已自动应用 EXIF/JXL Orientation 方向校正。

use std::io::Cursor;

use jxl_oxide::color::{ColourSpace, EnumColourEncoding, Primaries, RenderingIntent, TransferFunction as JxlTf, WhitePoint};
use jxl_oxide::{HdrType, InitializeResult, JxlImage, Moxcms, PixelFormat};
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{validate_decode_dims, DecodedImage};

use super::math::{
    linearize_transfer, mul_mat3, primaries_to_rec709_matrix, write_f16_rgba, Cicp,
    ColorPrimaries, TransferFunction, MAT3_IDENTITY, SDR_REF_WHITE_NITS,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata, LinearColorSpace, ToneMapOperator};

fn init_jxl_header_only(bytes: &[u8]) -> Option<JxlImage> {
    let mut uninit = JxlImage::builder().build_uninit();
    // 多数 JXL 头部在前 64KB 内即可初始化，必要时扩展至全量切片以兼容带超大 ICC/EXIF 的容器
    let mut fed = 0usize;
    let first = bytes.len().min(64 * 1024);
    uninit.feed_bytes(&bytes[..first]).ok()?;
    fed += first;
    match uninit.try_init().ok()? {
        InitializeResult::Initialized(img) => Some(img),
        InitializeResult::NeedMoreData(mut rest) => {
            if fed < bytes.len() {
                rest.feed_bytes(&bytes[fed..]).ok()?;
                if let InitializeResult::Initialized(img) = rest.try_init().ok()? {
                    return Some(img);
                }
            }
            None
        }
    }
}

/// 快速探测 JXL 色彩模型、位深与广色域/HDR 元信息（供 `color_core::probe` 调用，零全图解码）。
pub(crate) fn probe_jxl_color_meta(bytes: &[u8]) -> Option<crate::color_core::SourceColorMeta> {
    use crate::color_core::{ColorModel, SourceColorMeta};
    let img = init_jxl_header_only(bytes)?;
    let meta = &img.image_header().metadata;
    let bit_depth = meta.bit_depth.bits_per_sample().clamp(8, 32) as u8;
    let pix_fmt = img.pixel_format();
    let model = if pix_fmt.has_black() {
        ColorModel::Cmyk
    } else if matches!(pix_fmt, PixelFormat::Gray | PixelFormat::Graya) {
        ColorModel::Gray
    } else {
        ColorModel::Rgb
    };

    if let Some(ht) = img.hdr_type() {
        let tf_label = match ht {
            HdrType::Pq => "PQ",
            HdrType::Hlg => "HLG",
        };
        let primaries = img
            .rendered_cicp()
            .map(|c| ColorPrimaries::from_cicp(c[0]).label())
            .unwrap_or("BT.2020");
        return Some(SourceColorMeta {
            model,
            profile_name: format!("JPEG XL ({primaries} {tf_label})"),
            bit_depth: bit_depth.max(10),
            is_hdr: true,
            has_gain_map: false,
            needs_wide_pipeline: true,
        });
    }
    if let Some(c) = img.rendered_cicp() {
        let cicp = Cicp::from_raw(c[0], c[1], c[2], c[3] != 0);
        if cicp.is_hdr() {
            return Some(SourceColorMeta {
                model,
                profile_name: format!("JPEG XL ({})", cicp.profile_label()),
                bit_depth: bit_depth.max(10),
                is_hdr: true,
                has_gain_map: false,
                needs_wide_pipeline: true,
            });
        }
        if img.original_icc().is_none() {
            match cicp.primaries {
                ColorPrimaries::DisplayP3 => {
                    return Some(SourceColorMeta {
                        model,
                        profile_name: "Display P3".into(),
                        bit_depth,
                        is_hdr: false,
                        has_gain_map: false,
                        needs_wide_pipeline: true,
                    });
                }
                ColorPrimaries::Bt2020 => {
                    return Some(SourceColorMeta {
                        model,
                        profile_name: "BT.2020".into(),
                        bit_depth,
                        is_hdr: false,
                        has_gain_map: false,
                        needs_wide_pipeline: true,
                    });
                }
                _ => {}
            }
        }
    }
    Some(crate::color_core::probe::classify_from_icc(
        model,
        bit_depth,
        img.original_icc(),
        false,
    ))
}

/// 快速探测 JXL（裸码流或 ISOBMFF 容器）已应用旋转后的自然宽高。
pub fn probe_jxl_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let img = init_jxl_header_only(bytes)?;
    let (w, h) = (img.width(), img.height());
    (w > 0 && h > 0).then_some((w, h))
}

/// 探测 JXL（裸码流与 ISOBMFF 容器）的 HDR 元信息。
pub fn probe_jxl_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    if let Some(img) = init_jxl_header_only(bytes) {
        let meta = &img.image_header().metadata;
        let bit_depth = meta.bit_depth.bits_per_sample().clamp(8, 32) as u8;
        let target_nits = meta.tone_mapping.intensity_target;
        let max_nits = if target_nits > SDR_REF_WHITE_NITS { target_nits.min(10_000.0) } else { 1000.0 };

        if let Some(ht) = img.hdr_type() {
            let (kind, tf_label) = match ht {
                HdrType::Pq => (HdrKind::DisplayPQ, "PQ"),
                HdrType::Hlg => (HdrKind::DisplayHLG, "HLG"),
            };
            let primaries = img
                .rendered_cicp()
                .map(|c| ColorPrimaries::from_cicp(c[0]).label())
                .unwrap_or("BT.2020");
            return Some(HdrMetadata {
                kind,
                bit_depth,
                profile_label: format!("JPEG XL ({primaries} {tf_label})"),
                max_nits,
            });
        }
        if let Some(c) = img.rendered_cicp() {
            let cicp = Cicp::from_raw(c[0], c[1], c[2], c[3] != 0);
            if cicp.is_hdr() {
                return Some(HdrMetadata {
                    kind: HdrKind::from_transfer(cicp.transfer),
                    bit_depth,
                    profile_label: format!("JPEG XL ({})", cicp.profile_label()),
                    max_nits,
                });
            }
        }
        if let Some(icc) = img.original_icc() {
            if let Some(cicp) = super::detect_hdr_from_icc_profile(icc) {
                return Some(HdrMetadata {
                    kind: HdrKind::from_transfer(cicp.transfer),
                    bit_depth,
                    profile_label: format!("JPEG XL ({})", cicp.profile_label()),
                    max_nits,
                });
            }
        }
    }
    super::isobmff::probe_jxl(bytes)
}

fn jxl_linear_scrgb_encoding() -> EnumColourEncoding {
    EnumColourEncoding {
        colour_space: ColourSpace::Rgb,
        white_point: WhitePoint::D65,
        primaries: Primaries::Srgb,
        tf: JxlTf::Linear,
        rendering_intent: RenderingIntent::Relative,
    }
}

/// 根据 JXL `Render` 的颜色通道数与 `ExtraChannel` 列表精确解析真正的 Alpha 通道索引（规避误将 CMYK-K / Depth / Spot 读作 Alpha）。
fn resolve_jxl_alpha_channel(
    color_channels: usize,
    mut extra_is_alpha: impl Iterator<Item = bool>,
    total_channels: usize,
) -> Option<usize> {
    extra_is_alpha
        .position(|is_alpha| is_alpha)
        .map(|ec_idx| color_channels + ec_idx)
        .filter(|&idx| idx < total_channels)
}

fn find_render_alpha_channel(render: &jxl_oxide::Render, total_channels: usize) -> Option<usize> {
    let color_channels = render.color_channels().len();
    let (extra_infos, _) = render.extra_channels();
    resolve_jxl_alpha_channel(
        color_channels,
        extra_infos.iter().map(|ec| ec.is_alpha()),
        total_channels,
    )
}

/// 纯 Rust 解码 JXL 为线性 scRGB `RGBA16F`（支持 PQ/HLG/线性 HDR、广色域、深色深与 CMYK）；
/// 普通 8-bit sRGB 返回 `Ok(None)` 走轻量路径避免重复解码。
pub fn decode_jxl_hdr(bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    let img = JxlImage::builder()
        .read(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("JXL 头部解析失败: {e}")))?;
    decode_jxl_hdr_from_image(img)
}

fn decode_jxl_hdr_from_image(mut img: JxlImage) -> MiaoResult<Option<HdrLinearImage>> {
    img.set_cms(Moxcms);

    let (w, h) = (img.width(), img.height());
    let pixel_count = validate_decode_dims(w, h, "JXL")?;

    let meta = &img.image_header().metadata;
    let bit_depth = meta.bit_depth.bits_per_sample().clamp(8, 32) as u8;
    let intensity_target = meta.tone_mapping.intensity_target;
    let hdr_type = img.hdr_type();
    let native_cicp = img
        .rendered_cicp()
        .map(|c| Cicp::from_raw(c[0], c[1], c[2], c[3] != 0))
        .or_else(|| img.original_icc().and_then(super::detect_hdr_from_icc_profile));

    let is_hdr = hdr_type.is_some() || native_cicp.is_some_and(|c| c.is_hdr());
    let is_wide_gamut = native_cicp.is_some_and(|c| {
        matches!(c.primaries, ColorPrimaries::DisplayP3 | ColorPrimaries::Bt2020)
    });
    let is_cmyk = img.pixel_format().has_black();
    let has_custom_icc = img.original_icc().is_some();

    if !is_hdr && !is_wide_gamut && !is_cmyk && !has_custom_icc && bit_depth <= 8 {
        return Ok(None);
    }

    // HDR PQ/HLG 保持原生传输曲线由本引擎 BT.2408 数学核精确映射至 203 nits = 1.0 scRGB；
    // 其余（广色域 SDR / CMYK / ICC / 线性浮点）直接由 jxl-oxide + moxcms 转到线性 Rec.709 (scRGB)
    let use_native_pq_hlg = matches!(hdr_type, Some(HdrType::Pq | HdrType::Hlg))
        || native_cicp.is_some_and(|c| matches!(c.transfer, TransferFunction::Pq | TransferFunction::Hlg));
    if !use_native_pq_hlg {
        img.request_color_encoding(jxl_linear_scrgb_encoding());
    }

    let pix_fmt = img.pixel_format();
    let render = img
        .render_frame(0)
        .map_err(|e| MiaoError::DecodeFailed(format!("JXL 帧解码失败: {e}")))?;
    let fb = render.image_all_channels();
    let channels = fb.channels();
    let buf = fb.buf();
    let color_channels = render.color_channels().len();
    let is_gray = color_channels == 1 || matches!(pix_fmt, PixelFormat::Gray | PixelFormat::Graya);
    let min_channels = if is_gray { 1 } else { 3 };
    if channels < min_channels || buf.len() < pixel_count.saturating_mul(channels) {
        return Err(MiaoError::DecodeFailed(format!(
            "JXL 像素缓冲长度或通道数不足（channels={channels}, min={min_channels}）"
        )));
    }

    let alpha_idx = find_render_alpha_channel(&render, channels);

    let mut rgba16f = vec![0u16; pixel_count * 4];
    if use_native_pq_hlg {
        let cicp = native_cicp.unwrap_or_else(|| {
            let tf = match hdr_type {
                Some(HdrType::Hlg) => 18,
                _ => 16,
            };
            Cicp::from_raw(9, tf, 0, true)
        });
        let mat = primaries_to_rec709_matrix(cicp.primaries);
        let need_mat = mat != MAT3_IDENTITY;
        rgba16f.par_chunks_mut(4096 * 4).enumerate().for_each(|(ci, out)| {
            let start = ci * 4096;
            for (li, dst) in out.chunks_exact_mut(4).enumerate() {
                let s = (start + li) * channels;
                let rgb = if is_gray {
                    [buf[s], buf[s], buf[s]]
                } else {
                    [buf[s], buf[s + 1], buf[s + 2]]
                };
                let a = alpha_idx
                    .filter(|&idx| idx < channels)
                    .map_or(1.0, |idx| buf[s + idx].clamp(0.0, 1.0));
                let lin = linearize_transfer(rgb, cicp.transfer, cicp.primaries);
                let mapped = if need_mat { mul_mat3(&mat, lin) } else { lin };
                write_f16_rgba(dst, mapped, a);
            }
        });
    } else {
        // 场景线性浮点 JXL 若 intensity_target > 255 nits，按 BT.2408 203 nits 基准缩放
        let scale = if is_hdr && intensity_target > 256.0 {
            (intensity_target / SDR_REF_WHITE_NITS).clamp(1.0, 50.0)
        } else {
            1.0
        };
        rgba16f.par_chunks_mut(4096 * 4).enumerate().for_each(|(ci, out)| {
            let start = ci * 4096;
            for (li, dst) in out.chunks_exact_mut(4).enumerate() {
                let s = (start + li) * channels;
                let rgb = if is_gray {
                    [buf[s] * scale, buf[s] * scale, buf[s] * scale]
                } else {
                    [buf[s] * scale, buf[s + 1] * scale, buf[s + 2] * scale]
                };
                let a = alpha_idx
                    .filter(|&idx| idx < channels)
                    .map_or(1.0, |idx| buf[s + idx].clamp(0.0, 1.0));
                write_f16_rgba(dst, rgb, a);
            }
        });
    }

    let kind = match hdr_type {
        Some(HdrType::Pq) => HdrKind::DisplayPQ,
        Some(HdrType::Hlg) => HdrKind::DisplayHLG,
        None => native_cicp.filter(|c| c.is_hdr()).map_or(HdrKind::None, |c| HdrKind::from_transfer(c.transfer)),
    };
    let max_nits = if kind.is_hdr() {
        if intensity_target > SDR_REF_WHITE_NITS { intensity_target.min(10_000.0) } else { 1000.0 }
    } else {
        SDR_REF_WHITE_NITS
    };
    let profile_label = if let Some(c) = native_cicp {
        format!("JPEG XL ({})", c.profile_label())
    } else if is_cmyk {
        "JPEG XL (CMYK)".to_string()
    } else {
        "JPEG XL (sRGB)".to_string()
    };

    Ok(Some(HdrLinearImage {
        width: w,
        height: h,
        kind,
        color_space: LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth,
        max_nits,
        profile_label,
    }))
}

/// 纯 Rust 解码 JXL 为 8-bit sRGB `DecodedImage`（HDR 自动色调映射，广色域/CMYK 自动由 `moxcms` 映射至 sRGB）。
pub fn decode_jxl_srgb8_with_icc(
    bytes: &[u8],
    hdr_op: ToneMapOperator,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let mut img = JxlImage::builder()
        .read(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("JXL 头部解析失败: {e}")))?;

    let is_hdr = img.hdr_type().is_some()
        || img
            .rendered_cicp()
            .is_some_and(|c| Cicp::from_raw(c[0], c[1], c[2], c[3] != 0).is_hdr())
        || img
            .original_icc()
            .and_then(super::detect_hdr_from_icc_profile)
            .is_some();
    if is_hdr {
        let hdr_img = decode_jxl_hdr_from_image(img)?
            .ok_or_else(|| MiaoError::DecodeFailed("JXL HDR 解码返回空图像".into()))?;
        let sdr = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
        let (nw, nh) = (sdr.width, sdr.height);
        return Ok((sdr, nw, nh, None));
    }

    img.set_cms(Moxcms);
    img.request_color_encoding(EnumColourEncoding::srgb(RenderingIntent::Perceptual));
    let (w, h) = (img.width(), img.height());
    let pixel_count = validate_decode_dims(w, h, "JXL")?;
    let pix_fmt = img.pixel_format();
    let render = img
        .render_frame(0)
        .map_err(|e| MiaoError::DecodeFailed(format!("JXL 帧解码失败: {e}")))?;
    let fb = render.image_all_channels();
    let channels = fb.channels();
    let buf = fb.buf();
    let color_channels = render.color_channels().len();
    let is_gray = color_channels == 1 || matches!(pix_fmt, PixelFormat::Gray | PixelFormat::Graya);
    let min_channels = if is_gray { 1 } else { 3 };
    if channels < min_channels || buf.len() < pixel_count.saturating_mul(channels) {
        return Err(MiaoError::DecodeFailed("JXL 像素缓冲长度不足".into()));
    }

    let alpha_idx = find_render_alpha_channel(&render, channels);
    let has_alpha = alpha_idx.is_some();
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;

    let mut rgba = vec![0u8; pixel_count * 4];
    rgba.par_chunks_mut(4096 * 4).enumerate().for_each(|(ci, out)| {
        let start = ci * 4096;
        for (li, dst) in out.chunks_exact_mut(4).enumerate() {
            let s = (start + li) * channels;
            if is_gray {
                let g = to_u8(buf[s]);
                dst[0] = g;
                dst[1] = g;
                dst[2] = g;
            } else {
                dst[0] = to_u8(buf[s]);
                dst[1] = to_u8(buf[s + 1]);
                dst[2] = to_u8(buf[s + 2]);
            }
            dst[3] = alpha_idx.map_or(255, |idx| to_u8(buf[s + idx]));
        }
    });
    let decoded = DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?;
    Ok((decoded, w, h, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_minimal_jxl_codestream_natively() {
        // jxl-oxide 官方文档内置的合法 1x1 裸 JXL 码流样本
        const TINY_JXL: &[u8] = &[
            0xff, 0x0a, 0x30, 0x54, 0x10, 0x09, 0x08, 0x06, 0x01, 0x00, 0x78, 0x00,
            0x4b, 0x38, 0x41, 0x3c, 0xb6, 0x3a, 0x51, 0xfe, 0x00, 0x47, 0x1e, 0xa0,
            0x85, 0xb8, 0x27, 0x1a, 0x48, 0x45, 0x84, 0x1b, 0x71, 0x4f, 0xa8, 0x3e,
            0x8e, 0x30, 0x03, 0x92, 0x84, 0x01,
        ];
        let dims = probe_jxl_dimensions(TINY_JXL).expect("应能探测 JXL 尺寸");
        assert!(dims.0 > 0 && dims.1 > 0);
        let (img, w, h, _) = decode_jxl_srgb8_with_icc(TINY_JXL, ToneMapOperator::Auto)
            .expect("应能纯 Rust 解码 JXL");
        assert_eq!((img.width, img.height), (w, h));
        assert_eq!((w, h), dims);
    }

    #[test]
    fn resolves_jxl_alpha_channel_skipping_non_alpha_extra_channels() {
        // CMYKA: [Black, Alpha] -> Alpha 在索引 4（不可误将索引 3 的 Black K 当作 Alpha）
        assert_eq!(resolve_jxl_alpha_channel(3, [false, true].into_iter(), 5), Some(4));
        // CMYKA 反向 extra 顺序: [Alpha, Black] -> Alpha 在索引 3
        assert_eq!(resolve_jxl_alpha_channel(3, [true, false].into_iter(), 5), Some(3));
        // RGB + Depth + Spot（无 Alpha）-> None（默认完全不透明）
        assert_eq!(resolve_jxl_alpha_channel(3, [false, false].into_iter(), 5), None);
        // RGB + Depth + Alpha -> Alpha 在索引 4
        assert_eq!(resolve_jxl_alpha_channel(3, [false, true].into_iter(), 5), Some(4));
        // Gray + Depth + Alpha -> Alpha 在索引 2
        assert_eq!(resolve_jxl_alpha_channel(1, [false, true].into_iter(), 3), Some(2));
    }
}
