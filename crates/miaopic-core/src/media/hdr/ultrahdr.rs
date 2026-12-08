//! Ultra HDR JPEG（ISO 21496-1 / Adobe & Android `hdrgm` Gain Map）纯 Rust 解析与合成。
//!
//! 范式 C 核心逻辑：
//! 1. 扫描 JPEG 的 `APP1`（XMP `hdrgm:*` 参数）与 `APP2`（ISO 21496-1 与 MPF 副图偏移）；
//! 2. 用 `zune-jpeg` 分别解码 SDR 主图与增益图（Gain Map），双线性插值对齐到主图分辨率；
//! 3. 按 ISO 21496-1 公式合成线性 scRGB `RGBA16F`：
//!    - `log2(gain) = G_min + (G_max - G_min) * g^(1 / gamma)`
//!    - `I_hdr = (I_sdr + k_sdr) * 2^(log2(gain) * W) - k_hdr`
//! 4. SDR 缩略图场景下 `W = 0` 直接复用原汁原味的 SDR 主图，零色调映射偏差。

use half::f16;
use rayon::prelude::*;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::DecodedImage;
use crate::media::resize;

use super::math::{
    mul_mat3, primaries_to_rec709_matrix, sanitize_f32_for_f16, srgb_u8_to_linear_lut,
    ColorPrimaries, MAT3_IDENTITY, SDR_REF_WHITE_NITS,
};
use super::{extract_icc_description_ascii, HdrKind, HdrLinearImage, HdrMetadata};

/// Ultra HDR / ISO 21496-1 增益图元数据参数。
#[derive(Debug, Clone)]
pub struct GainMapParams {
    pub gain_map_min: [f32; 3],
    pub gain_map_max: [f32; 3],
    pub gamma: [f32; 3],
    pub offset_sdr: [f32; 3],
    pub offset_hdr: [f32; 3],
    pub hdr_capacity_min: f32,
    pub hdr_capacity_max: f32,
}

impl Default for GainMapParams {
    fn default() -> Self {
        Self {
            gain_map_min: [0.0; 3],
            gain_map_max: [2.0; 3], // 默认最大 4x (~800 nits)
            gamma: [1.0; 3],
            offset_sdr: [1.0 / 64.0; 3],
            offset_hdr: [1.0 / 64.0; 3],
            hdr_capacity_min: 0.0,
            hdr_capacity_max: 2.0,
        }
    }
}

/// 快速探测 JPEG 是否为 Ultra HDR（含 XMP `hdrgm` 或 ISO 21496-1 + 副图增益图）。
pub fn probe_ultrahdr(bytes: &[u8]) -> Option<HdrMetadata> {
    let (params, _gm_slice) = locate_gain_map(bytes)?;
    let max_boost = 2.0_f32.powf(params.hdr_capacity_max.max(params.gain_map_max[0]).clamp(0.0, 6.0));
    Some(HdrMetadata {
        kind: HdrKind::GainMap,
        bit_depth: 10,
        profile_label: format!("Ultra HDR Gain Map ({max_boost:.1}x)"),
        max_nits: (SDR_REF_WHITE_NITS * max_boost).min(10_000.0),
    })
}

/// 解码 Ultra HDR JPEG 的 SDR 主图（用于 0 色偏画廊缩略图）。
pub fn decode_ultrahdr_sdr_base(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    decode_ultrahdr_sdr_base_with_icc(bytes, false).map(|(img, _)| img)
}

/// 解码 Ultra HDR JPEG 的 SDR 主图并按需透传主图内嵌 ICC Profile（如 Display P3）。
pub fn decode_ultrahdr_sdr_base_with_icc(
    bytes: &[u8],
    extract_icc: bool,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let primary_end = find_primary_eoi(bytes).unwrap_or(bytes.len());
    decode_jpeg_to_rgba8_with_icc(&bytes[..primary_end], extract_icc)
}

/// 解码 Ultra HDR JPEG 并按权重 `weight ∈ [0, 1]` 合成线性 scRGB `RGBA16F`（原图分辨率）。
pub fn decode_ultrahdr_linear(bytes: &[u8], weight: f32) -> MiaoResult<Option<HdrLinearImage>> {
    decode_ultrahdr_linear_scaled(bytes, weight, 0)
}

/// 解码 Ultra HDR JPEG 并直接按目标长边 `max_edge`（`0` 表示原图）多核 LUT 并行合成线性 `RGBA16F`。
///
/// 当原图超过 `max_edge` 时，先用 SIMD 把 8-bit SDR 主图缩至目标尺寸，再在目标分辨率上
/// 查表合成 Gain Map 并直接产出 `RGBA16F`（免除全分辨率 `powf`、384MB `f32` 中间缓冲与二次 f16 缩放）。
pub fn decode_ultrahdr_linear_scaled(
    bytes: &[u8],
    weight: f32,
    max_edge: u32,
) -> MiaoResult<Option<HdrLinearImage>> {
    let Some((params, gm_bytes)) = locate_gain_map(bytes) else {
        return Ok(None);
    };
    let primary_end = find_primary_eoi(bytes).unwrap_or(bytes.len());
    let (mut base, primary_icc) = decode_jpeg_to_rgba8_with_icc(&bytes[..primary_end], true)?;
    let (gain, _) = decode_jpeg_to_rgba8_with_icc(gm_bytes, false)?;

    if max_edge > 0 && (base.width > max_edge || base.height > max_edge) {
        let (tw, th) = resize::fit_dimensions(base.width, base.height, max_edge);
        base = resize::resize_to(&base, tw, th)?;
    }

    let w = base.width as usize;
    let h = base.height as usize;
    let gw = gain.width as usize;
    let gh = gain.height as usize;
    let clamped_w = weight.clamp(0.0, 1.0);

    // 预计算 3 通道 × 256 项 `u8 gain -> weighted log2(gain)` 对数域查找表；
    // 遵循 ISO 21496-1 在对数域执行双线性插值后再 exp2()，消除明暗边界线性插值导致的亮边光晕。
    let mut log_gain_lut = [[0.0f32; 256]; 3];
    for (c, chan_lut) in log_gain_lut.iter_mut().enumerate() {
        let gamma = params.gamma[c].max(1e-4);
        let inv_gamma = 1.0 / gamma;
        let g_min = params.gain_map_min[c];
        let g_span = params.gain_map_max[c] - g_min;
        for (i, slot) in chan_lut.iter_mut().enumerate() {
            let g_val = i as f32 / 255.0;
            let log_gain = g_min + g_span * g_val.powf(inv_gamma);
            *slot = log_gain * clamped_w;
        }
    }

    // 识别主图 JPEG 内嵌广色域 ICC（如 Apple/Android 手机常见的 Display P3），
    // 在原色彩空间合成线性 HDR 后通过色域矩阵映射至 Rec.709 线性 scRGB（保留广色域负值）。
    let primary_primaries = primary_icc
        .as_deref()
        .map(detect_primary_icc_primaries)
        .unwrap_or(ColorPrimaries::Bt709);
    let gamut_mat = primaries_to_rec709_matrix(primary_primaries);
    let need_gamut_mat = gamut_mat != MAT3_IDENTITY;

    // 预计算每列 x 采样坐标（免除内循环重复除法与 floor）
    let x_samples: Vec<(usize, usize, f32)> = (0..w)
        .map(|x| {
            let gx_f = if w > 1 {
                (x as f32) * ((gw.saturating_sub(1)) as f32) / ((w - 1) as f32)
            } else {
                0.0
            };
            let gx0 = (gx_f.floor() as usize).min(gw.saturating_sub(1));
            let gx1 = (gx0 + 1).min(gw.saturating_sub(1));
            (gx0, gx1, gx_f - (gx0 as f32))
        })
        .collect();

    let srgb_lut = srgb_u8_to_linear_lut();
    let one_f16 = f16::from_f32(1.0).to_bits();
    let base_rgba = &base.rgba;
    let gain_rgba = &gain.rgba;

    let mut rgba16f = vec![0u16; w * h * 4];
    rgba16f
        .par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let gy_f = if h > 1 {
                (y as f32) * ((gh.saturating_sub(1)) as f32) / ((h - 1) as f32)
            } else {
                0.0
            };
            let gy0 = (gy_f.floor() as usize).min(gh.saturating_sub(1));
            let gy1 = (gy0 + 1).min(gh.saturating_sub(1));
            let ty = gy_f - (gy0 as f32);
            let inv_ty = 1.0 - ty;
            let row0 = gy0 * gw;
            let row1 = gy1 * gw;
            let base_row = y * w * 4;

            for (x, &(gx0, gx1, tx)) in x_samples.iter().enumerate() {
                let inv_tx = 1.0 - tx;
                let i00 = (row0 + gx0) * 4;
                let i10 = (row0 + gx1) * 4;
                let i01 = (row1 + gx0) * 4;
                let i11 = (row1 + gx1) * 4;
                let src_i = base_row + x * 4;
                let out_i = x * 4;

                let mut hdr_rgb = [0.0f32; 3];
                for c in 0..3 {
                    let lut = &log_gain_lut[c];
                    let l00 = lut[gain_rgba[i00 + c] as usize];
                    let l10 = lut[gain_rgba[i10 + c] as usize];
                    let l01 = lut[gain_rgba[i01 + c] as usize];
                    let l11 = lut[gain_rgba[i11 + c] as usize];
                    let log_boost =
                        (l00 * inv_tx + l10 * tx) * inv_ty + (l01 * inv_tx + l11 * tx) * ty;
                    let boost = log_boost.exp2();
                    let sdr_lin = srgb_lut[base_rgba[src_i + c] as usize];
                    hdr_rgb[c] =
                        ((sdr_lin + params.offset_sdr[c]) * boost - params.offset_hdr[c]).max(0.0);
                }
                let scrgb = if need_gamut_mat {
                    mul_mat3(&gamut_mat, hdr_rgb)
                } else {
                    hdr_rgb
                };
                dst_row[out_i] = f16::from_f32(sanitize_f32_for_f16(scrgb[0])).to_bits();
                dst_row[out_i + 1] = f16::from_f32(sanitize_f32_for_f16(scrgb[1])).to_bits();
                dst_row[out_i + 2] = f16::from_f32(sanitize_f32_for_f16(scrgb[2])).to_bits();
                dst_row[out_i + 3] = one_f16;
            }
        });

    let max_boost = 2.0_f32.powf(
        params
            .hdr_capacity_max
            .max(params.gain_map_max[0])
            .clamp(0.0, 6.0),
    );
    let profile_label = if need_gamut_mat {
        format!(
            "Ultra HDR Gain Map ({}, {max_boost:.1}x)",
            primary_primaries.label()
        )
    } else {
        format!("Ultra HDR Gain Map ({max_boost:.1}x)")
    };
    Ok(Some(HdrLinearImage {
        width: base.width,
        height: base.height,
        kind: HdrKind::GainMap,
        rgba16f,
        bit_depth: 10,
        max_nits: (SDR_REF_WHITE_NITS * max_boost).min(10_000.0),
        profile_label,
    }))
}

fn decode_jpeg_to_rgba8_with_icc(
    bytes: &[u8],
    extract_icc: bool,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut dec = JpegDecoder::new_with_options(std::io::Cursor::new(bytes), opts);
    dec.decode_headers()
        .map_err(|e| MiaoError::DecodeFailed(format!("Ultra HDR JPEG 头部解析失败: {e:?}")))?;
    let icc = if extract_icc { dec.icc_profile() } else { None };
    let pixels = dec
        .decode()
        .map_err(|e| MiaoError::DecodeFailed(format!("Ultra HDR JPEG 解码失败: {e:?}")))?;
    let info = dec
        .info()
        .ok_or_else(|| MiaoError::DecodeFailed("Ultra HDR JPEG 缺少尺寸头".into()))?;
    let img = DecodedImage::new(u32::from(info.width), u32::from(info.height), pixels)?;
    Ok((img, icc))
}

/// 从主图 JPEG 内嵌 ICC Profile 识别原色空间（优先识别 Display P3 / BT.2020）。
fn detect_primary_icc_primaries(icc: &[u8]) -> ColorPrimaries {
    if icc.len() < 132 || &icc[36..40] != b"acsp" {
        return ColorPrimaries::Bt709;
    }
    let tag_count = (u32::from_be_bytes([icc[128], icc[129], icc[130], icc[131]]) as usize).min(256);
    for i in 0..tag_count {
        let entry_off = 132 + i * 12;
        if entry_off + 12 > icc.len() {
            break;
        }
        if &icc[entry_off..entry_off + 4] == b"cicp" {
            let data_off = u32::from_be_bytes([
                icc[entry_off + 4],
                icc[entry_off + 5],
                icc[entry_off + 6],
                icc[entry_off + 7],
            ]) as usize;
            let data_len = u32::from_be_bytes([
                icc[entry_off + 8],
                icc[entry_off + 9],
                icc[entry_off + 10],
                icc[entry_off + 11],
            ]) as usize;
            if data_len >= 12 && data_off.saturating_add(12) <= icc.len() {
                let p = ColorPrimaries::from_cicp(icc[data_off + 8]);
                if !matches!(p, ColorPrimaries::Unknown(_)) {
                    return p;
                }
            }
        }
    }
    if let Some(desc) = extract_icc_description_ascii(icc) {
        let lower = desc.to_ascii_lowercase();
        if lower.contains("display p3") || lower.contains("dci-p3") || lower.contains("p3") {
            return ColorPrimaries::DisplayP3;
        }
        if lower.contains("2020") || lower.contains("2100") {
            return ColorPrimaries::Bt2020;
        }
    }
    ColorPrimaries::Bt709
}

/// 定位 Ultra HDR 增益图副图切片与参数（兼容 XMP `hdrgm`、ISO 21496-1 与 MPF 偏移）。
fn locate_gain_map(bytes: &[u8]) -> Option<(GainMapParams, &[u8])> {
    if bytes.len() < 32 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }

    let mut primary_has_hdrgm = false;
    let mut params = GainMapParams::default();
    let mut has_params = false;
    let mut mpf_secondary_offset: Option<usize> = None;

    scan_jpeg_markers(bytes, |marker, payload, seg_start| {
        if marker == 0xE1 {
            // APP1 XMP
            if let Some(xmp) = strip_xmp_prefix(payload) {
                if xmp.contains("hdrgm:") || xmp.contains("HDRGainMap") || xmp.contains("GainMap") {
                    primary_has_hdrgm = true;
                    if let Some(parsed) = parse_xmp_hdrgm(xmp) {
                        params = parsed;
                        has_params = true;
                    }
                }
            }
        } else if marker == 0xE2 {
            // APP2 MPF 或 ISO 21496-1
            if payload.starts_with(b"MPF\0") {
                if let Some(off) = parse_mpf_second_image_offset(&payload[4..], seg_start + 8) {
                    mpf_secondary_offset = Some(off);
                }
            } else if payload.starts_with(b"urn:iso:std:iso:ts:21496:-1\0") {
                primary_has_hdrgm = true;
                if let Some(p) = parse_iso21496_payload(&payload[28..]) {
                    params = p;
                    has_params = true;
                }
            }
        }
    });

    // 若主图头部既无 hdrgm/GainMap/ISO21496 标记也无 MPF 副图偏移，则直接判定为普通 SDR JPEG，
    // 严禁对每张普通 JPEG 逐字节扫描全文件寻找第二个 SOI（消除大图导入/预览的无效 CPU 开销）。
    if !(primary_has_hdrgm || has_params || mpf_secondary_offset.is_some()) {
        return None;
    }

    // 定位副图（先按 MPF 偏移，再回落主图 EOI 之后的第二个 SOI）
    let gm_start = mpf_secondary_offset
        .filter(|&o| o + 4 < bytes.len() && bytes[o] == 0xFF && bytes[o + 1] == 0xD8)
        .or_else(|| find_secondary_soi(bytes))?;
    let gm_slice = &bytes[gm_start..];

    // 副图自身常携带完整的 hdrgm XMP 或 ISO 21496-1 元数据（Android Ultra HDR 规范如此）
    let mut gm_has_hdrgm = false;
    scan_jpeg_markers(gm_slice, |marker, payload, _| {
        if marker == 0xE1 {
            if let Some(xmp) = strip_xmp_prefix(payload) {
                if xmp.contains("hdrgm:") || xmp.contains("GainMapMax") {
                    gm_has_hdrgm = true;
                    if let Some(parsed) = parse_xmp_hdrgm(xmp) {
                        params = parsed;
                        has_params = true;
                    }
                }
            }
        } else if marker == 0xE2 && payload.starts_with(b"urn:iso:std:iso:ts:21496:-1\0") {
            gm_has_hdrgm = true;
            if let Some(p) = parse_iso21496_payload(&payload[28..]) {
                params = p;
                has_params = true;
            }
        }
    });

    if !(primary_has_hdrgm || gm_has_hdrgm || has_params) {
        return None;
    }

    Some((params, gm_slice))
}

fn scan_jpeg_markers<F: FnMut(u8, &[u8], usize)>(bytes: &[u8], mut f: F) {
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xDA || marker == 0xD9 {
            break; // SOS / EOI
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_start = pos - 2;
        let len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if len < 2 || pos + len > bytes.len() {
            break;
        }
        let payload = &bytes[pos + 2..pos + len];
        f(marker, payload, seg_start);
        pos += len;
    }
}

fn find_primary_eoi(bytes: &[u8]) -> Option<usize> {
    // 跳过 APP 段，从 SOS 之后寻找首个 FF D9
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xDA {
            // 扫描熵编码数据至 EOI (FF D9)
            while pos + 1 < bytes.len() {
                if bytes[pos] == 0xFF && bytes[pos + 1] == 0xD9 {
                    return Some(pos + 2);
                }
                pos += 1;
            }
            return None;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD9) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if len < 2 || pos + len > bytes.len() {
            break;
        }
        pos += len;
    }
    None
}

fn find_secondary_soi(bytes: &[u8]) -> Option<usize> {
    let start = find_primary_eoi(bytes)?;
    let mut i = start;
    while i + 3 < bytes.len() {
        if bytes[i] == 0xFF && bytes[i + 1] == 0xD8 && bytes[i + 2] == 0xFF {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn strip_xmp_prefix(payload: &[u8]) -> Option<&str> {
    const PREFIX: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
    let rest = payload.strip_prefix(PREFIX)?;
    std::str::from_utf8(rest).ok()
}

/// 解析 XMP `hdrgm:` 关键浮点参数（支持属性写法与元素写法）。
fn parse_xmp_hdrgm(xmp: &str) -> Option<GainMapParams> {
    let mut p = GainMapParams::default();
    let mut found = false;

    if let Some(v) = extract_xmp_f32_triplet(xmp, "hdrgm:GainMapMin") {
        p.gain_map_min = v;
        found = true;
    }
    if let Some(v) = extract_xmp_f32_triplet(xmp, "hdrgm:GainMapMax") {
        p.gain_map_max = v;
        found = true;
    }
    if let Some(v) = extract_xmp_f32_triplet(xmp, "hdrgm:Gamma") {
        p.gamma = v;
        found = true;
    }
    if let Some(v) = extract_xmp_f32_triplet(xmp, "hdrgm:OffsetSDR") {
        p.offset_sdr = v;
        found = true;
    }
    if let Some(v) = extract_xmp_f32_triplet(xmp, "hdrgm:OffsetHDR") {
        p.offset_hdr = v;
        found = true;
    }
    if let Some(v) = extract_xmp_f32_scalar(xmp, "hdrgm:HDRCapacityMin") {
        p.hdr_capacity_min = v;
        found = true;
    }
    if let Some(v) = extract_xmp_f32_scalar(xmp, "hdrgm:HDRCapacityMax") {
        p.hdr_capacity_max = v;
        found = true;
    }
    if found || xmp.contains("hdrgm:Version") {
        Some(p)
    } else {
        None
    }
}

fn extract_xmp_f32_scalar(xmp: &str, key: &str) -> Option<f32> {
    // 形式 1：hdrgm:GainMapMax="2.3"
    let attr = format!("{key}=\"");
    if let Some(idx) = xmp.find(&attr) {
        let rest = &xmp[idx + attr.len()..];
        let end = rest.find('"')?;
        return rest[..end].trim().parse::<f32>().ok();
    }
    // 形式 2：<hdrgm:GainMapMax>2.3</hdrgm:GainMapMax>
    let open = format!("<{key}>");
    if let Some(idx) = xmp.find(&open) {
        let rest = &xmp[idx + open.len()..];
        let end = rest.find('<')?;
        return rest[..end].trim().parse::<f32>().ok();
    }
    None
}

fn extract_xmp_f32_triplet(xmp: &str, key: &str) -> Option<[f32; 3]> {
    if let Some(v) = extract_xmp_f32_scalar(xmp, key) {
        return Some([v, v, v]);
    }
    // 形式 3：<hdrgm:GainMapMax><rdf:Seq><rdf:li>...</rdf:li>...</rdf:Seq></hdrgm:GainMapMax>
    let open = format!("<{key}>");
    let close = format!("</{key}>");
    let start = xmp.find(&open)? + open.len();
    let end = xmp[start..].find(&close)? + start;
    let body = &xmp[start..end];
    let mut vals = Vec::new();
    let mut cur = body;
    while let Some(li) = cur.find("<rdf:li>") {
        let rest = &cur[li + 8..];
        let Some(li_end) = rest.find("</rdf:li>") else {
            break;
        };
        if let Ok(v) = rest[..li_end].trim().parse::<f32>() {
            vals.push(v);
        }
        cur = &rest[li_end + 9..];
    }
    match vals.len() {
        1 => Some([vals[0], vals[0], vals[0]]),
        n if n >= 3 => Some([vals[0], vals[1], vals[2]]),
        _ => None,
    }
}

/// 解析 APP2 `MPF\0` 目录中第 2 张图片（增益图）的绝对文件偏移。
fn parse_mpf_second_image_offset(tiff: &[u8], mpf_base_offset: usize) -> Option<usize> {
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..4] {
        [0x49, 0x49, 0x2A, 0x00] => true,
        [0x4D, 0x4D, 0x00, 0x2A] => false,
        _ => return None,
    };
    let rd16 = |o: usize| -> Option<u16> {
        let b: [u8; 2] = tiff.get(o..o + 2)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let rd32 = |o: usize| -> Option<u32> {
        let b: [u8; 4] = tiff.get(o..o + 4)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };

    let ifd_off = rd32(4)? as usize;
    let count = rd16(ifd_off)? as usize;
    for i in 0..count {
        let e = ifd_off + 2 + i * 12;
        let tag = rd16(e)?;
        if tag == 0xB002 {
            // MPEntry: 每项 16 字节，第 2 项的 offset 在 +24..+28
            let byte_count = rd32(e + 4)? as usize;
            let val_off = rd32(e + 8)? as usize;
            if byte_count >= 32 {
                let rel_off = rd32(val_off + 24)? as usize;
                if rel_off > 0 {
                    return Some(mpf_base_offset + rel_off);
                }
            }
        }
    }
    None
}

/// 解析 ISO 21496-1 二进制增益图元数据块（大端有理数）。
fn parse_iso21496_payload(buf: &[u8]) -> Option<GainMapParams> {
    // 最小版本 0：min_ver(2) + writer_ver(2) + flags(1) + base_headroom(8) + alt_headroom(8) + per_channel(40)
    if buf.len() < 61 {
        return None;
    }
    let flags = buf[4];
    let is_multichannel = (flags & 0x80) != 0;
    let rd_u32 = |o: usize| -> u32 { u32::from_be_bytes(buf[o..o + 4].try_into().unwrap()) };
    let rd_i32 = |o: usize| -> i32 { i32::from_be_bytes(buf[o..o + 4].try_into().unwrap()) };
    let frac_u = |o: usize| -> f32 {
        let num = rd_u32(o) as f32;
        let den = rd_u32(o + 4).max(1) as f32;
        num / den
    };
    let frac_s = |o: usize| -> f32 {
        let num = rd_i32(o) as f32;
        let den = rd_u32(o + 4).max(1) as f32;
        num / den
    };

    let base_headroom = frac_u(5);
    let alt_headroom = frac_u(13);
    let mut p = GainMapParams {
        hdr_capacity_min: base_headroom.min(alt_headroom),
        hdr_capacity_max: base_headroom.max(alt_headroom),
        ..GainMapParams::default()
    };

    let channels = if is_multichannel && buf.len() >= 21 + 120 { 3 } else { 1 };
    for c in 0..channels {
        let o = 21 + c * 40;
        let g_min = frac_s(o);
        let g_max = frac_s(o + 8);
        let gamma = frac_u(o + 16).max(1e-4);
        let off_sdr = frac_s(o + 24);
        let off_hdr = frac_s(o + 32);
        if channels == 1 {
            p.gain_map_min = [g_min; 3];
            p.gain_map_max = [g_max; 3];
            p.gamma = [gamma; 3];
            p.offset_sdr = [off_sdr; 3];
            p.offset_hdr = [off_hdr; 3];
        } else {
            p.gain_map_min[c] = g_min;
            p.gain_map_max[c] = g_max;
            p.gamma[c] = gamma;
            p.offset_sdr[c] = off_sdr;
            p.offset_hdr[c] = off_hdr;
        }
    }
    Some(p)
}
