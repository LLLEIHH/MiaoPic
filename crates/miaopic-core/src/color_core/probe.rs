//! 全格式源色彩元数据与内嵌 ICC 统一探测器（PNG / JPEG / WebP / TIFF / PSD / HDR）。

use std::io::Cursor;
use std::ops::ControlFlow;

use moxcms::{ColorProfile, DataColorSpace};
use tiff::tags::Tag;

use crate::media::decode::for_each_jpeg_marker;
use crate::media::format::ImageFormat;
use crate::media::hdr::HdrMetadata;
use crate::media::psd::header::{self as psd_header, PsdColorMode};

use super::icc_store::profile_display_name;
use super::{ColorCore, ColorModel, SourceColorMeta};

/// 跨全格式探测 `SourceColorMeta`（驱动 SQLite 持久化、画廊色彩徽标与双轨分流）。
pub fn probe_source_color_meta(
    fmt: ImageFormat,
    bytes: &[u8],
    hdr_meta: Option<&HdrMetadata>,
) -> SourceColorMeta {
    if let Some(hm) = hdr_meta.filter(|m| m.kind.is_hdr()) {
        return SourceColorMeta {
            model: ColorModel::Rgb,
            profile_name: hm.profile_label.clone(),
            bit_depth: hm.bit_depth.max(10),
            is_hdr: true,
            has_gain_map: matches!(hm.kind, crate::media::hdr::HdrKind::GainMap),
            needs_wide_pipeline: true,
        };
    }

    match fmt {
        ImageFormat::PsdRgb8 => probe_psd_color_meta(bytes),
        ImageFormat::Png => probe_png_color_meta(bytes),
        ImageFormat::Jpeg => probe_jpeg_color_meta(bytes),
        ImageFormat::WebP => probe_webp_color_meta(bytes),
        ImageFormat::Tiff => probe_tiff_color_meta(bytes),
        ImageFormat::Avif | ImageFormat::Heif => probe_isobmff_color_meta(bytes),
        ImageFormat::Jxl => crate::media::hdr::jxl::probe_jxl_color_meta(bytes)
            .unwrap_or_else(|| probe_isobmff_color_meta(bytes)),
        _ => SourceColorMeta::srgb8(),
    }
}

/// 从 WebP RIFF 容器中提取 `ICCP` 块字节。
pub fn extract_webp_icc(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let end = (pos + 8).checked_add(len)?;
        if end > bytes.len() {
            break;
        }
        if &bytes[pos..pos + 4] == b"ICCP" && len > 0 && len <= 16 * 1024 * 1024 {
            return Some(bytes[pos + 8..end].to_vec());
        }
        pos = end.saturating_add(len & 1);
    }
    None
}

/// 从 JPEG `APP2 (ICC_PROFILE\0)` 拼接完整多段 ICC，并探测 EXIF `Uncalibrated + R03`（Adobe RGB）。
pub fn extract_jpeg_icc_and_exif_adobe_rgb(bytes: &[u8]) -> (Option<Vec<u8>>, bool) {
    let mut icc_chunks: Vec<(u8, &[u8])> = Vec::new();
    let mut total_chunks: u8 = 0;
    let mut exif_adobe = false;

    for_each_jpeg_marker(bytes, |seg| {
        if seg.marker == 0xE2 {
            if let Some(rest) = seg.payload.strip_prefix(b"ICC_PROFILE\0") {
                if rest.len() >= 2 && rest[0] >= 1 && rest[1] >= 1 {
                    total_chunks = rest[1];
                    icc_chunks.push((rest[0], &rest[2..]));
                }
            }
        } else if seg.marker == 0xE1 {
            if let Some(tiff) = seg.payload.strip_prefix(b"Exif\0\0") {
                if exif_indicates_adobe_rgb(tiff) {
                    exif_adobe = true;
                }
            }
        }
        ControlFlow::Continue(())
    });

    if !icc_chunks.is_empty() && total_chunks > 0 {
        icc_chunks.sort_by_key(|(seq, _)| *seq);
        icc_chunks.dedup_by_key(|(seq, _)| *seq);
        if icc_chunks.len() == usize::from(total_chunks) {
            let total_len: usize = icc_chunks.iter().map(|(_, s)| s.len()).sum();
            if total_len > 0 && total_len <= 16 * 1024 * 1024 {
                let mut merged = Vec::with_capacity(total_len);
                for (_, s) in icc_chunks {
                    merged.extend_from_slice(s);
                }
                return (Some(merged), exif_adobe);
            }
        }
    }
    (None, exif_adobe)
}

/// 从 TIFF 头部提取色彩模型、位深与 Tag `34675` 内嵌 ICC。
pub fn extract_tiff_color_info(bytes: &[u8]) -> Option<(ColorModel, u8, Option<Vec<u8>>)> {
    let mut dec = tiff::decoder::Decoder::new(Cursor::new(bytes)).ok()?;
    let bits = dec
        .find_tag_unsigned_vec::<u16>(Tag::BitsPerSample)
        .ok()
        .flatten()
        .and_then(|v| v.first().copied())
        .unwrap_or(8) as u8;
    let photo = dec
        .find_tag_unsigned::<u16>(Tag::PhotometricInterpretation)
        .ok()
        .flatten();
    let model = match photo {
        Some(5) => ColorModel::Cmyk,
        Some(0 | 1) => ColorModel::Gray,
        Some(8..=10) => ColorModel::Lab,
        _ => ColorModel::Rgb,
    };
    let icc = dec
        .find_tag_unsigned_vec::<u8>(Tag::Unknown(34675))
        .ok()
        .flatten()
        .filter(|v| !v.is_empty());
    Some((model, bits.max(8), icc))
}

fn probe_psd_color_meta(bytes: &[u8]) -> SourceColorMeta {
    let Ok(h) = psd_header::parse_header_bytes(bytes) else {
        return SourceColorMeta::srgb8();
    };
    let model = match h.color_mode {
        PsdColorMode::Cmyk => ColorModel::Cmyk,
        PsdColorMode::Grayscale | PsdColorMode::Bitmap => ColorModel::Gray,
        PsdColorMode::Lab => ColorModel::Lab,
        _ => ColorModel::Rgb,
    };
    let mut cursor = Cursor::new(bytes);
    let embedded_icc = psd_header::scan(&mut cursor).ok().and_then(|m| m.embedded_icc);
    classify_from_icc(model, h.depth as u8, embedded_icc.as_deref(), false)
}

fn probe_png_color_meta(bytes: &[u8]) -> SourceColorMeta {
    let Ok(reader) = png::Decoder::new(Cursor::new(bytes)).read_info() else {
        return SourceColorMeta::srgb8();
    };
    let info = reader.info();
    let bit_depth = info.bit_depth as u8;
    let model = match info.color_type {
        png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha => ColorModel::Gray,
        _ => ColorModel::Rgb,
    };
    if let Some(c) = info.coding_independent_code_points {
        if matches!(c.color_primaries, 11 | 12) {
            return SourceColorMeta {
                model,
                profile_name: "Display P3".into(),
                bit_depth: bit_depth.max(8),
                is_hdr: false,
                has_gain_map: false,
                needs_wide_pipeline: true,
            };
        }
        if c.color_primaries == 9 {
            return SourceColorMeta {
                model,
                profile_name: "BT.2020".into(),
                bit_depth: bit_depth.max(8),
                is_hdr: false,
                has_gain_map: false,
                needs_wide_pipeline: true,
            };
        }
    }
    classify_from_icc(model, bit_depth.max(8), info.icc_profile.as_deref(), false)
}

fn probe_jpeg_color_meta(bytes: &[u8]) -> SourceColorMeta {
    let mut model = ColorModel::Rgb;
    let mut dec = zune_jpeg::JpegDecoder::new(zune_jpeg::zune_core::bytestream::ZCursor::new(bytes));
    if dec.decode_headers().is_ok() {
        match dec.input_colorspace() {
            Some(zune_jpeg::zune_core::colorspace::ColorSpace::CMYK
                | zune_jpeg::zune_core::colorspace::ColorSpace::YCCK) => {
                model = ColorModel::Cmyk;
            }
            Some(zune_jpeg::zune_core::colorspace::ColorSpace::Luma) => {
                model = ColorModel::Gray;
            }
            _ => {}
        }
    }
    let (icc, exif_adobe) = extract_jpeg_icc_and_exif_adobe_rgb(bytes);
    classify_from_icc(model, 8, icc.as_deref(), exif_adobe)
}

fn probe_webp_color_meta(bytes: &[u8]) -> SourceColorMeta {
    let icc = extract_webp_icc(bytes);
    classify_from_icc(ColorModel::Rgb, 8, icc.as_deref(), false)
}

fn probe_tiff_color_meta(bytes: &[u8]) -> SourceColorMeta {
    let Some((model, bits, icc)) = extract_tiff_color_info(bytes) else {
        return SourceColorMeta::srgb8();
    };
    classify_from_icc(model, bits, icc.as_deref(), false)
}

fn probe_isobmff_color_meta(bytes: &[u8]) -> SourceColorMeta {
    let p = crate::media::hdr::isobmff::probe_isobmff(bytes);
    let bit_depth = if p.bit_depth > 0 { p.bit_depth } else { 8 };
    if p.has_gain_map {
        return SourceColorMeta {
            model: ColorModel::Rgb,
            profile_name: if p.is_apple_gain_map {
                "Apple HDR Gain Map".into()
            } else {
                "ISO 21496-1 Gain Map".into()
            },
            bit_depth: bit_depth.max(8),
            is_hdr: true,
            has_gain_map: true,
            needs_wide_pipeline: true,
        };
    }
    if let Some(cicp) = p.cicp {
        if cicp.is_hdr() {
            return SourceColorMeta {
                model: ColorModel::Rgb,
                profile_name: cicp.profile_label(),
                bit_depth: bit_depth.max(10),
                is_hdr: true,
                has_gain_map: false,
                needs_wide_pipeline: true,
            };
        }
        if p.icc_profile.is_none() {
            match cicp.primaries {
                crate::media::hdr::math::ColorPrimaries::DisplayP3 => {
                    return SourceColorMeta {
                        model: ColorModel::Rgb,
                        profile_name: "Display P3".into(),
                        bit_depth,
                        is_hdr: false,
                        has_gain_map: false,
                        needs_wide_pipeline: true,
                    };
                }
                crate::media::hdr::math::ColorPrimaries::Bt2020 => {
                    return SourceColorMeta {
                        model: ColorModel::Rgb,
                        profile_name: "BT.2020".into(),
                        bit_depth,
                        is_hdr: false,
                        has_gain_map: false,
                        needs_wide_pipeline: true,
                    };
                }
                _ => {}
            }
        }
    }
    classify_from_icc(ColorModel::Rgb, bit_depth, p.icc_profile.as_deref(), false)
}

pub(crate) fn classify_from_icc(
    model: ColorModel,
    bit_depth: u8,
    icc_bytes: Option<&[u8]>,
    exif_adobe_rgb: bool,
) -> SourceColorMeta {
    if let Some(icc) = icc_bytes.filter(|b| !b.is_empty()) {
        if let Ok(prof) = ColorProfile::new_from_slice(icc) {
            let name = normalize_profile_badge_name(&profile_display_name(&prof, ""), model);
            let is_wide = model == ColorModel::Cmyk
                || bit_depth > 8
                || (prof.color_space == DataColorSpace::Rgb
                    && !ColorCore::is_identity_srgb_icc(icc)
                    && super::transform::is_wide_gamut_rgb_profile(&prof));
            return SourceColorMeta {
                model,
                profile_name: name,
                bit_depth,
                is_hdr: false,
                has_gain_map: false,
                needs_wide_pipeline: is_wide,
            };
        }
    }
    if exif_adobe_rgb && model == ColorModel::Rgb {
        return SourceColorMeta {
            model,
            profile_name: "Adobe RGB".into(),
            bit_depth,
            is_hdr: false,
            has_gain_map: false,
            needs_wide_pipeline: true,
        };
    }
    let profile_name = match model {
        ColorModel::Cmyk => "CMYK".into(),
        ColorModel::Gray => "Grayscale".into(),
        ColorModel::Lab => "CIELAB".into(),
        ColorModel::Rgb => "sRGB".into(),
    };
    SourceColorMeta {
        model,
        profile_name,
        bit_depth,
        is_hdr: false,
        has_gain_map: false,
        needs_wide_pipeline: model == ColorModel::Cmyk || bit_depth > 8,
    }
}

fn has_ascii_token(lower: &str, token: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == token)
}

fn normalize_profile_badge_name(raw_desc: &str, model: ColorModel) -> String {
    let trimmed = raw_desc.trim();
    if model == ColorModel::Cmyk {
        return if trimmed.is_empty() {
            "CMYK".into()
        } else {
            trimmed.to_string()
        };
    }
    if trimmed.is_empty() {
        return "sRGB".into();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("display p3")
        || lower.contains("display-p3")
        || lower.contains("dci-p3")
        || lower.contains("dci p3")
        || lower.contains("image p3")
        || lower.contains("apple p3")
        || has_ascii_token(&lower, "p3")
    {
        return "Display P3".into();
    }
    if lower.contains("adobe rgb") || lower.contains("adobe-rgb") || lower.contains("adobergb") {
        return "Adobe RGB".into();
    }
    if lower.contains("prophoto") || lower.contains("romm rgb") || lower.contains("romm-rgb") {
        return "ProPhoto RGB".into();
    }
    if lower.contains("bt.2020")
        || lower.contains("bt. 2020")
        || lower.contains("bt 2020")
        || lower.contains("bt2020")
        || lower.contains("rec.2020")
        || lower.contains("rec. 2020")
        || lower.contains("rec 2020")
        || lower.contains("rec2020")
        || lower.contains("2020-pq")
        || lower.contains("2020-hlg")
    {
        return "BT.2020".into();
    }
    if super::is_standard_srgb_description(trimmed)
        || matches!(lower.as_str(), "iec61966-2.1" | "iec 61966-2.1" | "iec61966-2-1")
    {
        return "sRGB".into();
    }
    trimmed.to_string()
}

/// 检查 EXIF TIFF 块中是否同时声明 `ColorSpace = 0xFFFF (Uncalibrated)` 与 `InteropIndex = "R03"`（相机 Adobe RGB 惯例）。
pub(crate) fn exif_indicates_adobe_rgb(tiff: &[u8]) -> bool {
    if tiff.len() < 16 {
        return false;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return false,
    };
    let rd16 = |o: usize| -> Option<u16> {
        let b: [u8; 2] = tiff.get(o..o + 2)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let rd32 = |o: usize| -> Option<u32> {
        let b: [u8; 4] = tiff.get(o..o + 4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    if rd16(2) != Some(42) {
        return false;
    }
    let Some(ifd0) = rd32(4).map(|v| v as usize) else { return false };
    let Some(exif_off) = find_ifd_tag_u32(tiff, ifd0, 0x8769, rd16, rd32) else {
        return false;
    };
    let cs = find_ifd_tag_u16(tiff, exif_off as usize, 0xA001, rd16, rd32);
    if cs != Some(0xFFFF) {
        return false;
    }
    let Some(interop_off) = find_ifd_tag_u32(tiff, exif_off as usize, 0xA005, rd16, rd32) else {
        return false;
    };
    let idx_off = interop_off as usize;
    let Some(count) = rd16(idx_off).map(|c| (c as usize).min(64)) else { return false };
    for i in 0..count {
        let base = idx_off + 2 + i * 12;
        if base + 12 > tiff.len() {
            break;
        }
        if rd16(base) == Some(0x0001) {
            return &tiff[base + 8..base + 11] == b"R03";
        }
    }
    false
}

fn find_ifd_tag_u32(
    tiff: &[u8],
    ifd_off: usize,
    target: u16,
    rd16: impl Fn(usize) -> Option<u16>,
    rd32: impl Fn(usize) -> Option<u32>,
) -> Option<u32> {
    let count = (rd16(ifd_off)? as usize).min(256);
    for i in 0..count {
        let base = ifd_off.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
        if base + 12 > tiff.len() {
            break;
        }
        if rd16(base)? == target {
            return rd32(base + 8);
        }
    }
    None
}

fn find_ifd_tag_u16(
    tiff: &[u8],
    ifd_off: usize,
    target: u16,
    rd16: impl Fn(usize) -> Option<u16>,
    rd32: impl Fn(usize) -> Option<u32>,
) -> Option<u16> {
    let count = (rd16(ifd_off)? as usize).min(256);
    for i in 0..count {
        let base = ifd_off.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
        if base + 12 > tiff.len() {
            break;
        }
        if rd16(base)? == target {
            return if rd16(base + 2)? == 3 {
                rd16(base + 8)
            } else {
                rd32(base + 8).map(|v| v as u16)
            };
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_profile_badge_name_avoids_substring_false_positives() {
        // 标准命名应精确归一化
        assert_eq!(normalize_profile_badge_name("Display P3", ColorModel::Rgb), "Display P3");
        assert_eq!(normalize_profile_badge_name("Apple P3-D65", ColorModel::Rgb), "Display P3");
        assert_eq!(normalize_profile_badge_name("Adobe RGB (1998)", ColorModel::Rgb), "Adobe RGB");
        assert_eq!(normalize_profile_badge_name("ProPhoto RGB", ColorModel::Rgb), "ProPhoto RGB");
        assert_eq!(normalize_profile_badge_name("ITU-R BT.2020", ColorModel::Rgb), "BT.2020");
        assert_eq!(normalize_profile_badge_name("Rec.2020 PQ", ColorModel::Rgb), "BT.2020");
        assert_eq!(normalize_profile_badge_name("sRGB IEC61966-2.1", ColorModel::Rgb), "sRGB");
        assert_eq!(normalize_profile_badge_name("", ColorModel::Rgb), "sRGB");

        // 含混淆子串的自定义/显示器配置文件不得被误归类
        assert_eq!(
            normalize_profile_badge_name("HP3000 Calibrated", ColorModel::Rgb),
            "HP3000 Calibrated"
        );
        assert_eq!(
            normalize_profile_badge_name("Step3 Studio Profile", ColorModel::Rgb),
            "Step3 Studio Profile"
        );
        assert_eq!(
            normalize_profile_badge_name("Canon 2020 Camera", ColorModel::Rgb),
            "Canon 2020 Camera"
        );
        assert_eq!(
            normalize_profile_badge_name("DELL U2723QE sRGB Mode", ColorModel::Rgb),
            "DELL U2723QE sRGB Mode"
        );
        assert_eq!(
            normalize_profile_badge_name("Linear sRGB", ColorModel::Rgb),
            "Linear sRGB"
        );
    }
}
