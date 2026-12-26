//! Ultra HDR JPEG（ISO 21496-1 / Adobe & Android `hdrgm` Gain Map）双纹理零 CPU 拆分与线性合成。

use half::f16;
use rayon::prelude::*;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{
    apply_exif_orientation, extract_exif_orientation, scan_jpeg_headers_once, validate_decode_dims,
    DecodedImage, MAX_DECODE_DIM,
};
use crate::media::format::ImageFormat;
use crate::media::resize;

use super::math::{
    mul_mat3, primaries_to_rec709_matrix, srgb_u8_to_linear_lut, write_f16_rgb_opaque,
    ColorPrimaries, MAT3_IDENTITY, SDR_REF_WHITE_NITS,
};
use super::ultrahdr_meta::locate_gain_map;
pub(crate) use super::ultrahdr_meta::find_jpeg_eoi;
pub use super::ultrahdr_meta::GainMapParams;
use super::{
    bilinear_axis_samples, extract_icc_description_ascii, find_icc_tag, HdrKind, HdrLinearImage,
    HdrMetadata,
};

/// 预览期零 CPU 合成双纹理载荷：8-bit SDR 基图 + 低分辨率 8-bit Gain Map（交由 Qt6 `QRhi` 单趟合成）。
#[derive(Clone, Debug)]
pub struct GainMapDualImage {
    pub width: u32,
    pub height: u32,
    pub base_rgba8: Vec<u8>,
    /// 主图原色：`0 = Rec.709/sRGB`, `1 = Display P3`, `2 = BT.2020`。
    pub base_primaries: u8,
    pub gainmap_width: u32,
    pub gainmap_height: u32,
    pub gainmap_rgba8: Vec<u8>,
    pub params: GainMapParams,
    pub max_nits: f32,
    pub profile_label: String,
}

/// 快速探测 JPEG 是否为 Ultra HDR（含 XMP `hdrgm` 或 ISO 21496-1 + 副图增益图）。
pub fn probe_ultrahdr(bytes: &[u8]) -> Option<HdrMetadata> {
    let (params, _) = locate_gain_map(bytes)?;
    let max_boost = params.max_boost();
    Some(HdrMetadata {
        kind: HdrKind::GainMap,
        bit_depth: 10,
        profile_label: format!("Ultra HDR Gain Map ({max_boost:.1}x)"),
        max_nits: (SDR_REF_WHITE_NITS * max_boost).min(10_000.0),
    })
}

/// 返回 Ultra HDR JPEG 中主图（SDR Base）的完整字节切片（截至首个 EOI `FF D9`）。
pub fn extract_ultrahdr_primary_jpeg(bytes: &[u8]) -> Option<&[u8]> {
    locate_gain_map(bytes)?;
    let primary_end = find_jpeg_eoi(bytes, false)?;
    bytes.get(..primary_end)
}

pub fn decode_ultrahdr_sdr_base_with_icc(
    bytes: &[u8],
    extract_icc: bool,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let primary_end = find_jpeg_eoi(bytes, false).unwrap_or(bytes.len());
    decode_jpeg_to_rgba8_with_icc(&bytes[..primary_end], extract_icc)
}

/// 预览期零 CPU 合成拆分：并行解码 SDR Base（RGBA8）与低分辨率 Gain Map（RGBA8），直接交付 GPU `QRhi`。
pub fn decode_ultrahdr_dual_scaled(
    bytes: &[u8],
    max_edge: u32,
) -> MiaoResult<Option<GainMapDualImage>> {
    let Some((params, gm_bytes)) = locate_gain_map(bytes) else {
        return Ok(None);
    };
    let primary_end = find_jpeg_eoi(bytes, false).unwrap_or(bytes.len());
    let primary_slice = &bytes[..primary_end];
    let orient = extract_exif_orientation(ImageFormat::Jpeg, primary_slice);

    let (base_res, gm_res) = rayon::join(
        || decode_jpeg_to_rgba8_with_icc(primary_slice, true),
        || decode_gain_map_jpeg(gm_bytes),
    );
    let (mut base, primary_icc) = base_res?;
    let gain = gm_res?;

    base = resize::fit_and_resize(base, max_edge)?;
    base = apply_exif_orientation(base, orient);

    let gm_rgba = expand_gainmap_to_rgba8(&gain);
    let (gm_w, gm_h) = (gain.width, gain.height);
    drop(gain);
    let mut gm_img = DecodedImage::new_opaque(gm_w, gm_h, gm_rgba)?;
    if max_edge > 0 {
        // Gain Map 分辨率无需超出已缩放的 Base 预览图（消除 4K/8K 原尺寸 Gain Map 冗余显存与缓存占用）
        let gm_cap = base.width.max(base.height);
        gm_img = resize::fit_and_resize(gm_img, gm_cap)?;
    }
    gm_img = apply_exif_orientation(gm_img, orient);

    let primaries = primary_icc
        .as_deref()
        .map(detect_primary_icc_primaries)
        .unwrap_or(ColorPrimaries::Bt709);
    let base_primaries = match primaries {
        ColorPrimaries::DisplayP3 => 1,
        ColorPrimaries::Bt2020 => 2,
        _ => 0,
    };
    let max_boost = params.max_boost();
    let profile_label = if base_primaries != 0 {
        format!("Ultra HDR Gain Map ({}, {max_boost:.1}x)", primaries.label())
    } else {
        format!("Ultra HDR Gain Map ({max_boost:.1}x)")
    };

    Ok(Some(GainMapDualImage {
        width: base.width,
        height: base.height,
        base_rgba8: base.rgba,
        base_primaries,
        gainmap_width: gm_img.width,
        gainmap_height: gm_img.height,
        gainmap_rgba8: gm_img.rgba,
        max_nits: (SDR_REF_WHITE_NITS * max_boost).min(10_000.0),
        params,
        profile_label,
    }))
}

pub fn decode_ultrahdr_linear(bytes: &[u8], weight: f32) -> MiaoResult<Option<HdrLinearImage>> {
    decode_ultrahdr_linear_scaled(bytes, weight, 0)
}

/// 解码 Ultra HDR JPEG 并按目标长边 `max_edge`（`0` 表示原图）在对数域 LUT 并行合成线性 `RGBA16F`（供 CPU 离线路径）。
pub fn decode_ultrahdr_linear_scaled(
    bytes: &[u8],
    weight: f32,
    max_edge: u32,
) -> MiaoResult<Option<HdrLinearImage>> {
    let Some((params, gm_bytes)) = locate_gain_map(bytes) else {
        return Ok(None);
    };
    let primary_end = find_jpeg_eoi(bytes, false).unwrap_or(bytes.len());
    let primary_slice = &bytes[..primary_end];
    let orient = extract_exif_orientation(ImageFormat::Jpeg, primary_slice);
    let (base_res, gm_res) = rayon::join(
        || decode_jpeg_to_rgba8_with_icc(primary_slice, true),
        || decode_gain_map_jpeg(gm_bytes),
    );
    let (mut base, primary_icc) = base_res?;
    let gain = gm_res?;

    base = resize::fit_and_resize(base, max_edge)?;

    let (w, h, gw, gh) = (
        base.width as usize,
        base.height as usize,
        gain.width as usize,
        gain.height as usize,
    );
    let clamped_w = weight.clamp(0.0, 1.0);
    let log_gain_lut: [[f32; 256]; 3] = std::array::from_fn(|c| {
        let inv_gamma = 1.0 / params.gamma[c].max(1e-4);
        let (g_min, g_span) = (params.gain_map_min[c], params.gain_map_max[c] - params.gain_map_min[c]);
        std::array::from_fn(|i| (g_min + g_span * (i as f32 / 255.0).powf(inv_gamma)) * clamped_w)
    });

    let primary_primaries = primary_icc
        .as_deref()
        .map(detect_primary_icc_primaries)
        .unwrap_or(ColorPrimaries::Bt709);
    let gamut_mat = primaries_to_rec709_matrix(primary_primaries);
    let need_gamut_mat = gamut_mat != MAT3_IDENTITY;

    let x_samples = bilinear_axis_samples(gw, w, gain.channels);
    let y_samples = bilinear_axis_samples(gh, h, gw * gain.channels);
    let srgb_lut = srgb_u8_to_linear_lut();
    let one_f16 = f16::from_f32(1.0).to_bits();
    let (base_rgba, gain_data, is_luma) = (&base.rgba, &gain.data, gain.channels == 1);

    let mut rgba16f = vec![0u16; w * h * 4];
    rgba16f.par_chunks_mut(w * 4).enumerate().for_each(|(y, dst_row)| {
        let (row0, row1, ty) = y_samples[y];
        let (inv_ty, base_row) = (1.0 - ty, y * w * 4);
        for (x, &(gx0, gx1, tx)) in x_samples.iter().enumerate() {
            let inv_tx = 1.0 - tx;
            let (i00, i10, i01, i11) = (row0 + gx0, row0 + gx1, row1 + gx0, row1 + gx1);
            let src_i = base_row + x * 4;
            let hdr_rgb: [f32; 3] = std::array::from_fn(|c| {
                let ch = if is_luma { 0 } else { c };
                let lut = &log_gain_lut[c];
                let log_boost = (lut[gain_data[i00 + ch] as usize] * inv_tx
                    + lut[gain_data[i10 + ch] as usize] * tx)
                    * inv_ty
                    + (lut[gain_data[i01 + ch] as usize] * inv_tx
                        + lut[gain_data[i11 + ch] as usize] * tx)
                        * ty;
                let sdr_lin = srgb_lut[base_rgba[src_i + c] as usize];
                ((sdr_lin + params.offset_sdr[c]) * log_boost.exp2() - params.offset_hdr[c]).max(0.0)
            });
            let scrgb = if need_gamut_mat { mul_mat3(&gamut_mat, hdr_rgb) } else { hdr_rgb };
            write_f16_rgb_opaque(&mut dst_row[x * 4..x * 4 + 4], scrgb, one_f16);
        }
    });

    let (rgba16f, out_w, out_h) = crate::media::decode::orient_interleaved(
        rgba16f,
        base.width,
        base.height,
        4,
        orient,
    );

    let max_boost = params.max_boost();
    let profile_label = if need_gamut_mat {
        format!("Ultra HDR Gain Map ({}, {max_boost:.1}x)", primary_primaries.label())
    } else {
        format!("Ultra HDR Gain Map ({max_boost:.1}x)")
    };
    Ok(Some(HdrLinearImage {
        width: out_w,
        height: out_h,
        kind: HdrKind::GainMap,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: 10,
        max_nits: (SDR_REF_WHITE_NITS * max_boost).min(10_000.0),
        profile_label,
    }))
}

struct GainMapBuffer {
    width: u32,
    height: u32,
    channels: usize, // 1 = Luma, 3 = RGB
    data: Vec<u8>,
}

fn expand_gainmap_to_rgba8(gm: &GainMapBuffer) -> Vec<u8> {
    let px = (gm.width as usize) * (gm.height as usize);
    let mut rgba = Vec::with_capacity(px * 4);
    if gm.channels == 1 {
        for &g in gm.data.iter().take(px) {
            rgba.extend_from_slice(&[g, g, g, 255]);
        }
    } else {
        for rgb in gm.data.chunks_exact(3).take(px) {
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    rgba
}

fn jpeg_opts(cs: Option<ColorSpace>) -> DecoderOptions {
    let opts = DecoderOptions::default()
        .set_max_width(MAX_DECODE_DIM as usize)
        .set_max_height(MAX_DECODE_DIM as usize);
    match cs {
        Some(c) => opts.jpeg_set_out_colorspace(c),
        None => opts,
    }
}

fn decode_gain_map_jpeg(bytes: &[u8]) -> MiaoResult<GainMapBuffer> {
    if scan_jpeg_headers_once(bytes).is_progressive_bomb() {
        return Err(MiaoError::DecodeFailed(
            "Ultra HDR Gain Map 渐进式 JPEG 超出安全上限，已拒绝解码".into(),
        ));
    }
    let mut probe = JpegDecoder::new_with_options(std::io::Cursor::new(bytes), jpeg_opts(None));
    probe
        .decode_headers()
        .map_err(|e| MiaoError::DecodeFailed(format!("Ultra HDR Gain Map 头部解析失败: {e:?}")))?;
    let info = probe
        .info()
        .ok_or_else(|| MiaoError::DecodeFailed("Ultra HDR Gain Map 缺少尺寸头".into()))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let px = validate_decode_dims(w, h, "Ultra HDR Gain Map")?;

    let (out_cs, channels) = if info.components == 1 { (ColorSpace::Luma, 1) } else { (ColorSpace::RGB, 3) };
    probe.set_options(jpeg_opts(Some(out_cs)));
    let data = probe
        .decode()
        .map_err(|e| MiaoError::DecodeFailed(format!("Ultra HDR Gain Map 解码失败: {e:?}")))?;
    let expected = px
        .checked_mul(channels)
        .ok_or_else(|| MiaoError::DecodeFailed("Ultra HDR Gain Map 缓冲尺寸溢出".into()))?;
    if data.len() < expected {
        return Err(MiaoError::DecodeFailed(format!(
            "Ultra HDR Gain Map 像素缓冲不足：期望 {expected}，实际 {}",
            data.len()
        )));
    }
    Ok(GainMapBuffer { width: w, height: h, channels, data })
}

fn decode_jpeg_to_rgba8_with_icc(
    bytes: &[u8],
    extract_icc: bool,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let scan = scan_jpeg_headers_once(bytes);
    if scan.is_progressive_bomb() {
        return Err(MiaoError::DecodeFailed(
            "Ultra HDR 主图渐进式 JPEG 超出安全上限，已拒绝解码".into(),
        ));
    }
    let mut dec = JpegDecoder::new_with_options(std::io::Cursor::new(bytes), jpeg_opts(Some(ColorSpace::RGBA)));
    dec.decode_headers()
        .map_err(|e| MiaoError::DecodeFailed(format!("Ultra HDR JPEG 头部解析失败: {e:?}")))?;
    if let Some(info) = dec.info() {
        validate_decode_dims(u32::from(info.width), u32::from(info.height), "Ultra HDR JPEG")?;
    }
    let icc = if !extract_icc {
        None
    } else if let Some(p) = dec.icc_profile().filter(|b| !b.is_empty()) {
        Some(p)
    } else if scan.has_app2_icc {
        crate::media::decode_color::resolve_jpeg_rgb_icc(bytes, None)
    } else if scan.exif_adobe_rgb {
        let adobe = crate::color_core::ColorCore::global().adobe_rgb_icc_bytes();
        (!adobe.is_empty()).then(|| adobe.to_vec())
    } else {
        None
    };
    let pixels = dec
        .decode()
        .map_err(|e| MiaoError::DecodeFailed(format!("Ultra HDR JPEG 解码失败: {e:?}")))?;
    let info = dec
        .info()
        .ok_or_else(|| MiaoError::DecodeFailed("Ultra HDR JPEG 缺少尺寸头".into()))?;
    Ok((DecodedImage::new(u32::from(info.width), u32::from(info.height), pixels)?, icc))
}

pub(crate) fn detect_primary_icc_primaries(icc: &[u8]) -> ColorPrimaries {
    if let Some(tag) = find_icc_tag(icc, b"cicp").filter(|t| t.len() >= 12) {
        let p = ColorPrimaries::from_cicp(tag[8]);
        if !matches!(p, ColorPrimaries::Unknown(_)) {
            return p;
        }
    }
    if let Some(desc) = extract_icc_description_ascii(icc) {
        let lower = desc.to_ascii_lowercase();
        if lower.contains("p3") {
            return ColorPrimaries::DisplayP3;
        }
        if lower.contains("2020") || lower.contains("2100") {
            return ColorPrimaries::Bt2020;
        }
    }
    ColorPrimaries::Bt709
}
