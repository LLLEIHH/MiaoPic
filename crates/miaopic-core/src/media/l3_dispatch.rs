//! L3 动态插件调度桥接：解码归一化（轨 A sRGB8 / 轨 B 线性 FP16）、AVIF 4:4:4 UI 分流与 JPEG⇄JXL 无损重打包。

use std::collections::HashSet;

use half::f16;
use miaopic_codec_abi::{
    caps, MiaoCodecColorSpace, MiaoCodecHdrKind, MiaoCodecPixelFormat,
};

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;
use super::hdr::math::srgb_u8_to_f16_bits_lut;
use super::hdr::{HdrKind, HdrLinearImage, LinearColorSpace, ToneMapOperator};
use super::l3_host::{
    codecs_for_decode, codecs_for_encode, codecs_for_transcode, L3DecodedRaw, L3EncodeRequest,
};

pub(crate) type L3DecodedSrgbTuple = (DecodedImage, u32, u32, Option<Vec<u8>>);

/// 尝试通过已常驻的 L3 插件解码为 8-bit sRGB `DecodedImage`（含自然尺寸与延迟 ICC）。
pub(crate) fn try_decode_srgb8_with_icc(
    ext: &str,
    bytes: &[u8],
    target_edge_hint: Option<u32>,
    hdr_op: ToneMapOperator,
) -> Option<MiaoResult<L3DecodedSrgbTuple>> {
    let ext = ext.trim().trim_start_matches('.');
    if ext.is_empty() {
        return None;
    }
    let codecs = codecs_for_decode(ext, 0);
    if codecs.is_empty() {
        return None;
    }
    let max_edge = target_edge_hint.unwrap_or(0);
    let mut last_err = None;
    for codec in codecs {
        match codec.decode_bytes(bytes, ext, max_edge) {
            Ok(raw) => return Some(raw_to_srgb8_tuple(raw, hdr_op)),
            Err(err) => last_err = Some(err),
        }
    }
    last_err.map(Err)
}

/// 统一未知扩展名 L3 解码回退入口（消除多处伪造 `ImageFormat::Png` 的重复样板）。
pub(crate) fn try_decode_unknown_ext_via_l3(
    ext: &str,
    bytes: &[u8],
    target_edge_hint: Option<u32>,
    hdr_op: ToneMapOperator,
) -> Option<L3DecodedSrgbTuple> {
    try_decode_srgb8_with_icc(ext, bytes, target_edge_hint, hdr_op).and_then(Result::ok)
}

/// 尝试通过已常驻的 L3 插件解码为轨 B 线性 `HdrLinearImage`（支持 `RAW_LINEAR_16BIT` 等能力优先）。
pub(crate) fn try_decode_hdr_linear(
    ext: &str,
    bytes: &[u8],
    max_edge: u32,
    required_caps: u64,
) -> Option<MiaoResult<HdrLinearImage>> {
    let codecs = codecs_for_decode(ext, required_caps);
    if codecs.is_empty() {
        return None;
    }
    let mut last_err = None;
    for codec in codecs {
        match codec.decode_bytes(bytes, ext, max_edge) {
            Ok(raw) => return Some(raw_to_hdr_linear(raw)),
            Err(err) => last_err = Some(err),
        }
    }
    last_err.map(Err)
}

/// 判定图像是否属于含锐利细字/UI 图标/高彩度边界的界面截图或矢量切图（对应架构文档 §6.3）。
///
/// 当返回 `true` 时，导出 AVIF 自动路由至支持 YUV 4:4:4 的插件（如 `rav1e` / `libaom`）并置位
/// `chroma_444 = true`，杜绝 `YUV 4:2:0` 色度半采样造成的红字/细线边缘发虚渗色；
/// 摄影与 3D 渲染图返回 `false`，走 `SVT-AV1` 4:2:0 极速高压缩路径。
pub fn classify_ui_graphics_chroma_444(rgba: &[u8], width: u32, height: u32) -> bool {
    let (w, h) = (width as usize, height as usize);
    let Some(min_len) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    if w == 0 || h == 0 || rgba.len() < min_len {
        return false;
    }
    // 1) 透明图标 / UI 切图通常含大量纯透明或半透明边界，直接启用 4:4:4 护边缘
    let step_x = (w / 128).max(1);
    let step_y = (h / 128).max(1);
    let mut sampled = 0usize;
    let mut transparent = 0usize;
    let mut sharp_chroma_edges = 0usize;
    let mut quantized_palette: HashSet<u32> = HashSet::with_capacity(256);

    for y in (0..h).step_by(step_y) {
        let row_off = y * w * 4;
        for x in (0..w).step_by(step_x) {
            let i = row_off + x * 4;
            let (r, g, b, a) = (rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]);
            sampled += 1;
            if a < 250 {
                transparent += 1;
            }
            // 量化到 5-bit/通道统计离散色板密度
            let key = (u32::from(r >> 3) << 10) | (u32::from(g >> 3) << 5) | u32::from(b >> 3);
            if quantized_palette.len() < 1024 {
                quantized_palette.insert(key);
            }
            // 检测水平相邻像素的高色度锐利跃变（典型红字/蓝字/高对比按钮边界）
            if x + 1 < w {
                let ni = i + 4;
                let (nr, ng, nb) = (rgba[ni], rgba[ni + 1], rgba[ni + 2]);
                let dr = r.abs_diff(nr);
                let dg = g.abs_diff(ng);
                let db = b.abs_diff(nb);
                let chroma_delta = dr.abs_diff(dg).max(dr.abs_diff(db)).max(dg.abs_diff(db));
                if chroma_delta >= 72 && dr.max(dg).max(db) >= 96 {
                    sharp_chroma_edges += 1;
                }
            }
        }
    }

    if sampled == 0 {
        return false;
    }
    // 存在明显透明区域、或离散色板极少（典型扁平 UI/图标/文字图）、或高频锐利彩字边缘
    let has_alpha_ui = transparent * 100 >= sampled * 3;
    let flat_palette = quantized_palette.len() <= 96 && sampled >= 64;
    let sharp_colored_text = sharp_chroma_edges * 1000 >= sampled * 12;
    has_alpha_ui || flat_palette || sharp_colored_text
}

/// 尝试通过 L3 编码插件编码 8-bit RGBA（AVIF 自动按 UI 分类优先挑选 4:4:4 或 4:2:0 插件）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_encode_rgba8_via_l3(
    rgba: &[u8],
    width: u32,
    height: u32,
    target_fmt: &str,
    quality: u8,
    lossless: bool,
    bg_rgb: Option<[u8; 3]>,
    icc: Option<&[u8]>,
) -> Option<MiaoResult<(Vec<u8>, String, bool)>> {
    let want_444 = target_fmt == "avif" && (lossless || classify_ui_graphics_chroma_444(rgba, width, height));

    // AVIF 双路能力匹配：UI/无损优先匹配 ENCODE_AVIF_444（rav1e/libaom），摄影优先匹配 ENCODE_AVIF_420（SVT-AV1）
    let mut candidates = if target_fmt == "avif" {
        let primary_cap = if want_444 { caps::ENCODE_AVIF_444 } else { caps::ENCODE_AVIF_420 };
        let mut list = codecs_for_encode("avif", primary_cap);
        for fallback in codecs_for_encode("avif", 0) {
            if !list.iter().any(|c| c.info.library_path == fallback.info.library_path) {
                list.push(fallback);
            }
        }
        list
    } else {
        codecs_for_encode(target_fmt, 0)
    };

    if candidates.is_empty() {
        return None;
    }
    let mut last_err = None;
    for codec in candidates.drain(..) {
        let caps_flags = codec.info.caps_flags;
        // 若回退到仅支持 4:2:0（不含 ENCODE_AVIF_444）的 AVIF 插件，降级请求标志避免误报不支持
        let use_444 = if target_fmt == "avif" {
            want_444
                && ((caps_flags & caps::ENCODE_AVIF_444) != 0
                    || (caps_flags & caps::ENCODE_AVIF_420) == 0)
        } else {
            false
        };
        let req = L3EncodeRequest {
            rgba,
            width,
            height,
            format_ext: target_fmt,
            quality,
            lossless,
            chroma_444: use_444,
            bg_rgb,
            icc,
        };
        match codec.encode_rgba8(&req) {
            Ok(bytes) => return Some(Ok((bytes, codec.info.name.clone(), use_444))),
            Err(err) => last_err = Some(err),
        }
    }
    last_err.map(Err)
}

/// 尝试通过 L3 插件执行无损重打包（例如 `libjxl` 的 JPEG ⇄ JXL 15%–22% 无损缩容与逐字节还原）。
pub(crate) fn try_transcode_lossless_via_l3(
    src_bytes: &[u8],
    src_ext: &str,
    dst_ext: &str,
) -> Option<MiaoResult<(Vec<u8>, String)>> {
    let is_jpeg_jxl = matches!((src_ext, dst_ext), ("jpg" | "jpeg", "jxl") | ("jxl", "jpg" | "jpeg"));
    if !is_jpeg_jxl {
        return None;
    }
    let codecs = codecs_for_transcode(caps::TRANSCODE_JPEG_JXL);
    if codecs.is_empty() {
        return None;
    }
    let mut last_err = None;
    for codec in codecs {
        match codec.transcode_bytes(src_bytes, src_ext, dst_ext) {
            Ok(bytes) => return Some(Ok((bytes, codec.info.name.clone()))),
            Err(err) => last_err = Some(err),
        }
    }
    last_err.map(Err)
}

fn raw_to_srgb8_tuple(
    raw: L3DecodedRaw,
    hdr_op: ToneMapOperator,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let (nw, nh) = (raw.natural_width, raw.natural_height);
    match raw.pixel_format {
        MiaoCodecPixelFormat::Rgba8 => {
            if raw.color_space == MiaoCodecColorSpace::Cmyk8 {
                let rgba = crate::color_core::convert_cmyk8_to_srgb8(
                    &raw.pixels,
                    None,
                    raw.icc.as_deref(),
                )
                .map_err(MiaoError::DecodeFailed)?;
                let img = DecodedImage::new_opaque(raw.width, raw.height, rgba)?;
                return Ok((img, nw, nh, None));
            }
            let img = DecodedImage::new_with_alpha(raw.width, raw.height, raw.pixels, raw.has_alpha)?;
            Ok((img, nw, nh, raw.icc))
        }
        MiaoCodecPixelFormat::Rgba16F | MiaoCodecPixelFormat::Rgba32F => {
            let hdr_img = raw_to_hdr_linear(raw)?;
            let sdr = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
            Ok((sdr, nw, nh, None))
        }
    }
}

fn raw_to_hdr_linear(raw: L3DecodedRaw) -> MiaoResult<HdrLinearImage> {
    let pixel_count = (raw.width as usize)
        .checked_mul(raw.height as usize)
        .ok_or_else(|| MiaoError::DecodeFailed("L3 HDR 尺寸溢出".into()))?;
    if raw.pixel_format == MiaoCodecPixelFormat::Rgba8 && raw.color_space == MiaoCodecColorSpace::Cmyk8 {
        if raw.pixels.len() < pixel_count * 4 {
            return Err(MiaoError::DecodeFailed("L3 CMYK8 像素长度不足".into()));
        }
        let transform = crate::color_core::ColorCore::global()
            .resolve_cmyk_to_linear_p3_f32(raw.icc.as_deref())
            .map_err(MiaoError::DecodeFailed)?;
        let mut cmyk_f32 = Vec::with_capacity(pixel_count * 4);
        for px in raw.pixels[..pixel_count * 4].chunks_exact(4) {
            cmyk_f32.push(f32::from(px[0]) / 255.0);
            cmyk_f32.push(f32::from(px[1]) / 255.0);
            cmyk_f32.push(f32::from(px[2]) / 255.0);
            cmyk_f32.push(f32::from(px[3]) / 255.0);
        }
        let mut rgb_f32 = vec![0.0f32; pixel_count * 3];
        transform
            .transform(&cmyk_f32, &mut rgb_f32)
            .map_err(|e| MiaoError::DecodeFailed(format!("L3 CMYK8→Linear P3 变换失败: {e:?}")))?;
        let one_f16 = f16::from_f32(1.0).to_bits();
        let mut rgba16f = Vec::with_capacity(pixel_count * 4);
        for rgb in rgb_f32.chunks_exact(3) {
            rgba16f.push(f16::from_f32(if rgb[0].is_finite() { rgb[0] } else { 0.0 }).to_bits());
            rgba16f.push(f16::from_f32(if rgb[1].is_finite() { rgb[1] } else { 0.0 }).to_bits());
            rgba16f.push(f16::from_f32(if rgb[2].is_finite() { rgb[2] } else { 0.0 }).to_bits());
            rgba16f.push(one_f16);
        }
        return Ok(HdrLinearImage {
            width: raw.width,
            height: raw.height,
            kind: HdrKind::None,
            color_space: LinearColorSpace::LinearDisplayP3,
            rgba16f,
            bit_depth: raw.bit_depth.max(8),
            max_nits: 203.0,
            profile_label: format!("L3:{}:CMYK", raw.plugin_name),
        });
    }
    let color_space = match raw.color_space {
        MiaoCodecColorSpace::LinearDisplayP3 => LinearColorSpace::LinearDisplayP3,
        _ => LinearColorSpace::ScRgb,
    };
    let kind = match raw.hdr_kind {
        MiaoCodecHdrKind::SceneLinear => HdrKind::SceneLinear,
        MiaoCodecHdrKind::DisplayPq => HdrKind::DisplayPQ,
        MiaoCodecHdrKind::DisplayHlg => HdrKind::DisplayHLG,
        MiaoCodecHdrKind::GainMap => HdrKind::GainMap,
        MiaoCodecHdrKind::None => HdrKind::None,
    };

    let rgba16f = match raw.pixel_format {
        MiaoCodecPixelFormat::Rgba16F => {
            if raw.pixels.len() < pixel_count * 8 {
                return Err(MiaoError::DecodeFailed("L3 RGBA16F 像素长度不足".into()));
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for chunk in raw.pixels[..pixel_count * 8].chunks_exact(2) {
                let bits = u16::from_le_bytes([chunk[0], chunk[1]]);
                out.push(if f16::from_bits(bits).to_f32().is_finite() { bits } else { 0 });
            }
            out
        }
        MiaoCodecPixelFormat::Rgba32F => {
            if raw.pixels.len() < pixel_count * 16 {
                return Err(MiaoError::DecodeFailed("L3 RGBA32F 像素长度不足".into()));
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for chunk in raw.pixels[..pixel_count * 16].chunks_exact(4) {
                let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                out.push(f16::from_f32(if v.is_finite() { v } else { 0.0 }).to_bits());
            }
            out
        }
        MiaoCodecPixelFormat::Rgba8 => {
            if raw.pixels.len() < pixel_count * 4 {
                return Err(MiaoError::DecodeFailed("L3 RGBA8 像素长度不足".into()));
            }
            let icc_transform = raw
                .icc
                .as_deref()
                .filter(|b| !b.is_empty() && !crate::color_core::ColorCore::is_identity_srgb_icc(b))
                .and_then(|icc| {
                    crate::color_core::ColorCore::global()
                        .build_rgb_to_linear_p3_f32(Some(icc))
                        .ok()
                });
            if let Some((transform, prof_name)) = icc_transform {
                const CHUNK_PX: usize = 4096;
                let mut rgb_in = Vec::with_capacity(CHUNK_PX * 3);
                let mut rgb_out = vec![0.0f32; CHUNK_PX * 3];
                let mut out = Vec::with_capacity(pixel_count * 4);
                for chunk in raw.pixels[..pixel_count * 4].chunks(CHUNK_PX * 4) {
                    let count = chunk.len() / 4;
                    rgb_in.clear();
                    for px in chunk.chunks_exact(4) {
                        rgb_in.push(f32::from(px[0]) / 255.0);
                        rgb_in.push(f32::from(px[1]) / 255.0);
                        rgb_in.push(f32::from(px[2]) / 255.0);
                    }
                    rgb_out.resize(count * 3, 0.0);
                    transform
                        .transform(&rgb_in, &mut rgb_out)
                        .map_err(|e| MiaoError::DecodeFailed(format!("L3 RGBA8 ICC→Linear P3 变换失败: {e:?}")))?;
                    for (px, lin) in chunk.chunks_exact(4).zip(rgb_out.chunks_exact(3)) {
                        out.push(f16::from_f32(if lin[0].is_finite() { lin[0] } else { 0.0 }).to_bits());
                        out.push(f16::from_f32(if lin[1].is_finite() { lin[1] } else { 0.0 }).to_bits());
                        out.push(f16::from_f32(if lin[2].is_finite() { lin[2] } else { 0.0 }).to_bits());
                        out.push(f16::from_f32(f32::from(px[3]) / 255.0).to_bits());
                    }
                }
                return Ok(HdrLinearImage {
                    width: raw.width,
                    height: raw.height,
                    kind,
                    color_space: LinearColorSpace::LinearDisplayP3,
                    rgba16f: out,
                    bit_depth: raw.bit_depth.max(8),
                    max_nits: raw.max_nits,
                    profile_label: format!("L3:{}:{prof_name}", raw.plugin_name),
                });
            }
            let lut = srgb_u8_to_f16_bits_lut();
            let mut out = Vec::with_capacity(pixel_count * 4);
            for px in raw.pixels[..pixel_count * 4].chunks_exact(4) {
                out.push(lut[usize::from(px[0])]);
                out.push(lut[usize::from(px[1])]);
                out.push(lut[usize::from(px[2])]);
                out.push(f16::from_f32(f32::from(px[3]) / 255.0).to_bits());
            }
            out
        }
    };

    Ok(HdrLinearImage {
        width: raw.width,
        height: raw.height,
        kind,
        color_space,
        rgba16f,
        bit_depth: raw.bit_depth,
        max_nits: raw.max_nits,
        profile_label: format!("L3:{}", raw.plugin_name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_to_hdr_linear_applies_embedded_wide_gamut_icc_on_rgba8() {
        let p3_icc = moxcms::ColorProfile::new_display_p3()
            .encode()
            .expect("应能导出 Display P3 ICC");
        let raw = L3DecodedRaw {
            width: 1,
            height: 1,
            natural_width: 1,
            natural_height: 1,
            pixel_format: MiaoCodecPixelFormat::Rgba8,
            color_space: MiaoCodecColorSpace::Srgb8,
            hdr_kind: MiaoCodecHdrKind::None,
            bit_depth: 8,
            has_alpha: false,
            max_nits: 203.0,
            pixels: vec![255, 0, 0, 255],
            icc: Some(p3_icc),
            plugin_name: "test-plugin".into(),
        };
        let hdr = raw_to_hdr_linear(raw).expect("内嵌 Display P3 ICC 的 RGBA8 应成功转换");
        assert_eq!(hdr.color_space, LinearColorSpace::LinearDisplayP3);
        let r = f16::from_bits(hdr.rgba16f[0]).to_f32();
        let g = f16::from_bits(hdr.rgba16f[1]).to_f32();
        let b = f16::from_bits(hdr.rgba16f[2]).to_f32();
        let a = f16::from_bits(hdr.rgba16f[3]).to_f32();
        assert!((r - 1.0).abs() < 0.02, "Display P3 纯红在线性 P3 下 R 应接近 1.0，实际 {r}");
        assert!(g.abs() < 0.02 && b.abs() < 0.02, "G={g}, B={b} 应接近 0");
        assert!((a - 1.0).abs() < 0.01);
    }
}
