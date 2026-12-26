//! Radiance HDR 与相机 RAW 内嵌高清 JPEG 预览提取。

use std::io::Cursor;

use half::f16;
use image::codecs::hdr::HdrDecoder;
use image::ImageDecoder;
use rawler::decoders::{RawDecodeParams, WellKnownIFD};
use rawler::formats::tiff::IFD;
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use rawler::rawsource::RawSource;
use rawler::tags::{ExifTag, TiffCommonTag};
use rawler::Orientation as RawOrientation;
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{
    apply_exif_orientation, decode_jpeg_for_hint_with_icc, extract_explicit_exif_orientation,
    parse_tiff_orientation, validate_decode_dims, DecodedImage,
};
use crate::media::format::ImageFormat;
use crate::media::thumb_policy::ThumbTier;

use super::math::{
    chromaticities_to_rec709_matrix, mul_mat3, write_f16_rgb_opaque, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

pub fn probe_radiance_hdr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    (bytes.len() >= 10 && (bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE"))).then(
        || HdrMetadata {
            kind: HdrKind::SceneLinear,
            bit_depth: 32,
            profile_label: "Radiance RGBE (Linear)".to_string(),
            max_nits: 1000.0,
        },
    )
}

/// 纯 Rust 解码 Radiance HDR (`.hdr` / `.pic` / `.rgbe`) 为线性 scRGB `RGBA16F`。
pub fn decode_radiance_hdr(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let primaries_mat = parse_radiance_primaries(bytes).unwrap_or(MAT3_IDENTITY);
    let dec = HdrDecoder::new(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("Radiance HDR 头部解析失败: {e}")))?;
    let (w, h) = dec.dimensions();
    let pixel_count = crate::media::decode::validate_decode_dims(w, h, "Radiance HDR")?;
    let rgb_len = pixel_count
        .checked_mul(12)
        .ok_or_else(|| MiaoError::DecodeFailed("Radiance HDR 像素缓冲溢出".into()))?;
    let mut rgb_bytes = vec![0u8; rgb_len];
    dec.read_image(&mut rgb_bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("Radiance HDR 像素解码失败: {e}")))?;

    let need_mat = primaries_mat != MAT3_IDENTITY;
    let one_f16 = f16::from_f32(1.0).to_bits();
    let mut rgba16f = vec![0u16; pixel_count * 4];
    rgba16f
        .par_chunks_exact_mut(4)
        .zip(rgb_bytes.par_chunks_exact(12))
        .for_each(|(dst, src)| {
            let rgb = [
                f32::from_ne_bytes(src[0..4].try_into().unwrap()),
                f32::from_ne_bytes(src[4..8].try_into().unwrap()),
                f32::from_ne_bytes(src[8..12].try_into().unwrap()),
            ];
            let mapped = if need_mat { mul_mat3(&primaries_mat, rgb) } else { rgb };
            write_f16_rgb_opaque(dst, mapped, one_f16);
        });

    Ok(HdrLinearImage {
        width: w,
        height: h,
        kind: HdrKind::SceneLinear,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: 32,
        max_nits: 1000.0,
        profile_label: "Radiance RGBE (Linear)".to_string(),
    })
}

fn parse_radiance_primaries(bytes: &[u8]) -> Option<super::math::Mat3> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]);
    for line in head.lines() {
        if let Some(rest) = line.strip_prefix("PRIMARIES=") {
            let nums: Vec<f32> = rest.split_whitespace().filter_map(|s| s.parse().ok()).collect();
            if nums.len() >= 8 {
                return Some(chromaticities_to_rec709_matrix(nums[..8].try_into().unwrap()));
            }
        }
        if line.is_empty() {
            break;
        }
    }
    None
}

pub fn probe_camera_raw_metadata(ext: &str) -> HdrMetadata {
    HdrMetadata {
        kind: HdrKind::SceneLinear,
        bit_depth: 14,
        profile_label: format!("Camera RAW ({})", ext.to_ascii_uppercase()),
        max_nits: 1000.0,
    }
}

/// 纯 Rust（`rawler`，LGPL-2.1）16-bit 线性相机 RAW 原片解拜耳显影（保留线性高光，输出 scRGB `RGBA16F`）。
pub fn decode_camera_raw_linear(ext: &str, bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let rawsource = RawSource::new_from_slice(bytes);
    let decoder = rawler::get_decoder(&rawsource)
        .map_err(|e| MiaoError::DecodeFailed(format!("相机 RAW 解码器匹配失败 (.{ext}): {e}")))?;
    // 解码前先以 dummy 模式预检传感器尺寸上限，拦截畸形超大 RAW OOM
    if let Ok(meta_img) = decoder.raw_image(&rawsource, &RawDecodeParams::default(), true) {
        if meta_img.width > 0 && meta_img.height > 0 {
            let pre_w = u32::try_from(meta_img.width)
                .map_err(|_| MiaoError::DecodeFailed("相机 RAW 宽度溢出".into()))?;
            let pre_h = u32::try_from(meta_img.height)
                .map_err(|_| MiaoError::DecodeFailed("相机 RAW 高度溢出".into()))?;
            crate::media::decode::validate_decode_dims(pre_w, pre_h, "Camera RAW")?;
        }
    }
    let rawimage = decoder
        .raw_image(&rawsource, &RawDecodeParams::default(), false)
        .map_err(|e| MiaoError::DecodeFailed(format!("相机 RAW 原始数据解码失败 (.{ext}): {e}")))?;
    let raw_w = u32::try_from(rawimage.width)
        .map_err(|_| MiaoError::DecodeFailed("相机 RAW 宽度溢出".into()))?;
    let raw_h = u32::try_from(rawimage.height)
        .map_err(|_| MiaoError::DecodeFailed("相机 RAW 高度溢出".into()))?;
    crate::media::decode::validate_decode_dims(raw_w, raw_h, "Camera RAW")?;
    let orientation = rawimage.orientation;

    // 跳过 ProcessingStep::SRgb，直出白平衡与色彩矩阵校准后的场景线性 Rec.709 浮点数据
    let develop = RawDevelop::new_with(&[
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::FujiRotate,
        ProcessingStep::CropActiveArea,
        ProcessingStep::WhiteBalance,
        ProcessingStep::Calibrate,
        ProcessingStep::CropDefault,
    ]);
    let intermediate = develop
        .develop_intermediate(&rawimage)
        .map_err(|e| MiaoError::DecodeFailed(format!("相机 RAW 线性显影失败 (.{ext}): {e}")))?;
    // 显影完成后立刻释放原始 Bayer 传感器缓冲，降低 60MP RAW 峰值内存 ~240 MiB
    drop(rawimage);

    let dim = intermediate.dim();
    let src_w = u32::try_from(dim.w).map_err(|_| MiaoError::DecodeFailed("相机 RAW 宽度溢出".into()))?;
    let src_h = u32::try_from(dim.h).map_err(|_| MiaoError::DecodeFailed("相机 RAW 高度溢出".into()))?;
    let pixel_count = crate::media::decode::validate_decode_dims(src_w, src_h, "Camera RAW")?;
    let one_f16 = f16::from_f32(1.0).to_bits();

    let mut rgba16f = vec![0u16; pixel_count * 4];
    match intermediate {
        Intermediate::Monochrome(pix) => {
            rgba16f
                .par_chunks_exact_mut(4)
                .zip(pix.data.par_iter())
                .for_each(|(dst, &v)| {
                    write_f16_rgb_opaque(dst, [v, v, v], one_f16);
                });
        }
        Intermediate::ThreeColor(pix) => {
            rgba16f
                .par_chunks_exact_mut(4)
                .zip(pix.data.par_iter())
                .for_each(|(dst, &rgb)| {
                    write_f16_rgb_opaque(dst, rgb, one_f16);
                });
        }
        Intermediate::FourColor(pix) => {
            rgba16f
                .par_chunks_exact_mut(4)
                .zip(pix.data.par_iter())
                .for_each(|(dst, &c)| {
                    write_f16_rgb_opaque(dst, [c[0], c[1], c[2]], one_f16);
                });
        }
    }

    let (width, height, rgba16f) = apply_raw_orientation(rgba16f, src_w, src_h, orientation);
    Ok(HdrLinearImage {
        width,
        height,
        kind: HdrKind::SceneLinear,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: 16,
        max_nits: 1000.0,
        profile_label: format!("Camera RAW Linear ({})", ext.to_ascii_uppercase()),
    })
}

fn apply_raw_orientation(
    src: Vec<u16>,
    width: u32,
    height: u32,
    orientation: RawOrientation,
) -> (u32, u32, Vec<u16>) {
    let (transpose, flip_x, flip_y) = orientation.to_flips();
    if !transpose && !flip_x && !flip_y {
        return (width, height, src);
    }
    let (w, h) = (width as usize, height as usize);
    let (out_w, out_h) = if transpose { (h, w) } else { (w, h) };
    let mut dst = vec![0u16; w * h * 4];
    for y in 0..h {
        let fy = if flip_y { h - 1 - y } else { y };
        for x in 0..w {
            let fx = if flip_x { w - 1 - x } else { x };
            let (dx, dy) = if transpose { (fy, fx) } else { (fx, fy) };
            let s = (y * w + x) * 4;
            let d = (dy * out_w + dx) * 4;
            dst[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    (out_w as u32, out_h as u32, dst)
}

fn jpeg_slice_from_ifd<'a>(ifd: &IFD, bytes: &'a [u8]) -> Option<&'a [u8]> {
    let off = ifd
        .get_entry(ExifTag::JPEGInterchangeFormat)
        .and_then(|e| e.value.get_u64(0).ok().flatten())? as usize;
    let len = ifd
        .get_entry(ExifTag::JPEGInterchangeFormatLength)
        .and_then(|e| e.value.get_u64(0).ok().flatten())? as usize;
    let end = off.checked_add(len)?;
    if len >= 256 && end <= bytes.len() && bytes[off..off + 3] == [0xFF, 0xD8, 0xFF] {
        Some(&bytes[off..end])
    } else {
        None
    }
}

fn extract_jpeg_from_decoder<'a>(
    decoder: &dyn rawler::decoders::Decoder,
    bytes: &'a [u8],
) -> Option<&'a [u8]> {
    let mut best: Option<&'a [u8]> = None;
    let mut consider = |ifd: &IFD| {
        if let Some(slice) = jpeg_slice_from_ifd(ifd, bytes) {
            if best.is_none_or(|b| slice.len() > b.len()) {
                best = Some(slice);
            }
        }
    };
    for wk in [WellKnownIFD::Preview, WellKnownIFD::Root] {
        if let Ok(Some(ifd)) = decoder.ifd(wk) {
            consider(&ifd);
            if let Some(subs) = ifd.get_sub_ifd_all(TiffCommonTag::SubIFDs) {
                for sub in subs {
                    consider(sub);
                }
            }
        }
    }
    best
}

/// 通过 `rawler` 的 IFD 目录（Preview / Root / SubIFDs）直接 O(1) 定位内嵌 JPEG 切片，避免 24MB 线性字节扫描。
fn extract_jpeg_via_rawler_ifd(bytes: &[u8]) -> Option<&[u8]> {
    let rawsource = RawSource::new_from_slice(bytes);
    let decoder = rawler::get_decoder(&rawsource).ok()?;
    extract_jpeg_from_decoder(decoder.as_ref(), bytes)
}

fn extract_raf_embedded_jpeg(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() >= 92 && bytes.starts_with(b"FUJIFILMCCD-RAW ") {
        let off = u32::from_be_bytes(bytes[84..88].try_into().ok()?) as usize;
        let len = u32::from_be_bytes(bytes[88..92].try_into().ok()?) as usize;
        if let Some(end) = off.checked_add(len).filter(|&e| len >= 512 && e <= bytes.len()) {
            if bytes[off..off + 3] == [0xFF, 0xD8, 0xFF] {
                return Some(&bytes[off..end]);
            }
        }
    }
    None
}

fn scan_raw_embedded_jpeg_linear(bytes: &[u8]) -> Option<&[u8]> {
    let limit = bytes.len().min(24 * 1024 * 1024);
    let (mut best, mut pos): (Option<&[u8]>, usize) = (None, 0);
    while pos + 4 < limit {
        if bytes[pos] == 0xFF
            && bytes[pos + 1] == 0xD8
            && bytes[pos + 2] == 0xFF
            && matches!(bytes[pos + 3], 0xE0 | 0xE1 | 0xDB | 0xC0 | 0xC4 | 0xFE)
        {
            let window = &bytes[pos..bytes.len().min(pos + 16 * 1024 * 1024)];
            if let Some(rel_end) = super::ultrahdr::find_jpeg_eoi(window, true) {
                let slice = &window[..rel_end];
                if slice.len() >= 256 && best.is_none_or(|b| slice.len() > b.len()) {
                    best = Some(slice);
                }
                pos += rel_end;
                continue;
            }
        }
        pos += 1;
    }
    best
}

/// 纯 Rust 极速提取相机 RAW 内嵌的最大高清 JPEG 预览图（优先 RAF 头与 `rawler` IFD 索引，再回退线性扫描）。
pub fn extract_raw_embedded_jpeg(bytes: &[u8]) -> Option<&[u8]> {
    extract_raf_embedded_jpeg(bytes)
        .or_else(|| extract_jpeg_via_rawler_ifd(bytes))
        .or_else(|| scan_raw_embedded_jpeg_linear(bytes))
}

/// 解析内嵌 JPEG 预览图的最终 EXIF Orientation：
/// 若内嵌 JPEG 自身携带显式 Orientation（含 `1` 表示相机已预旋像素），以之为准；
/// 若内嵌 JPEG 缺失 Orientation 标签，则继承外层 RAW TIFF / 解码器方向，防止竖拍 RAW 预览侧倒。
fn resolve_embedded_jpeg_orientation(
    jpeg: &[u8],
    outer_raw_bytes: &[u8],
    decoder_orient: impl FnOnce() -> Option<u16>,
) -> u16 {
    if let Some(o) = extract_explicit_exif_orientation(ImageFormat::Jpeg, jpeg) {
        return o;
    }
    decoder_orient()
        .filter(|o| (1..=8).contains(o))
        .or_else(|| parse_tiff_orientation(outer_raw_bytes).filter(|o| (1..=8).contains(o)))
        .unwrap_or(1)
}

/// 优先利用 `rawler` 直接提取相机 RAW 内嵌高清预览/IFD 缩略图（零 24MB 线性扫描，单次打开 `rawler` 解码器），未命中时再回退线性 JPEG 扫描。
/// 当携带 `target_edge_hint` 时，对内嵌高像素 JPEG 自动启用 IDCT 1/2·1/4·1/8 块级预缩放，并优先选用满足尺寸的中等内嵌预览。
pub(crate) fn decode_raw_embedded_preview_with_icc(
    bytes: &[u8],
    tier: ThumbTier,
    target_edge_hint: Option<u32>,
) -> Option<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let orient_dims = |nw: u32, nh: u32, orient: u16| -> (u32, u32) {
        if orient >= 5 { (nh, nw) } else { (nw, nh) }
    };

    // 1) Fujifilm RAF 头部 O(1) 偏移直出 -> 走 IDCT 预缩放或 SIMD `zune-jpeg` 并保留内嵌 ICC
    if let Some(jpeg) = extract_raf_embedded_jpeg(bytes) {
        if let Ok((img, nw, nh, icc)) = decode_jpeg_for_hint_with_icc(jpeg, true, tier, target_edge_hint) {
            let orient = resolve_embedded_jpeg_orientation(jpeg, bytes, || None);
            let (ow, oh) = orient_dims(nw, nh, orient);
            return Some((apply_exif_orientation(img, orient), ow, oh, icc));
        }
    }

    // 2) 单次打开 `rawler` 解码器：先 O(1) 检查 IFD 内嵌 JPEG 切片（保留 ICC + IDCT/SIMD 解码），
    //    再按目标边长选取 `preview_image` / `full_image` / `thumbnail_image`（支持 CR3 BMFF、DNG SubIFD 等布局）
    let rawsource = RawSource::new_from_slice(bytes);
    if let Ok(decoder) = rawler::get_decoder(&rawsource) {
        let params = RawDecodeParams::default();
        if let Some(jpeg) = extract_jpeg_from_decoder(decoder.as_ref(), bytes) {
            if let Ok((img, nw, nh, icc)) = decode_jpeg_for_hint_with_icc(jpeg, true, tier, target_edge_hint) {
                let orient = resolve_embedded_jpeg_orientation(jpeg, bytes, || {
                    decoder.raw_metadata(&rawsource, &params).ok().and_then(|m| m.exif.orientation)
                });
                let (ow, oh) = orient_dims(nw, nh, orient);
                return Some((apply_exif_orientation(img, orient), ow, oh, icc));
            }
        }
        let dyn_img = if let Some(edge) = target_edge_hint.filter(|&e| e > 0 && e <= 1024) {
            let min_preview_long = edge.saturating_mul(2);
            decoder
                .preview_image(&rawsource, &params)
                .ok()
                .flatten()
                .filter(|p| p.width().max(p.height()) >= min_preview_long)
                .or_else(|| decoder.full_image(&rawsource, &params).ok().flatten())
                .or_else(|| decoder.preview_image(&rawsource, &params).ok().flatten())
                .or_else(|| decoder.thumbnail_image(&rawsource, &params).ok().flatten())
        } else {
            decoder
                .full_image(&rawsource, &params)
                .ok()
                .flatten()
                .or_else(|| decoder.preview_image(&rawsource, &params).ok().flatten())
                .or_else(|| decoder.thumbnail_image(&rawsource, &params).ok().flatten())
        };
        if let Some(img) = dyn_img {
            if validate_decode_dims(img.width(), img.height(), "Camera RAW preview").is_ok() {
                let has_alpha = img.color().has_alpha();
                let rgba = img.to_rgba8();
                if let Ok(decoded) =
                    DecodedImage::new_with_alpha(rgba.width(), rgba.height(), rgba.into_raw(), has_alpha)
                {
                    let orient = decoder
                        .raw_metadata(&rawsource, &params)
                        .ok()
                        .and_then(|m| m.exif.orientation)
                        .filter(|o| (1..=8).contains(o))
                        .or_else(|| parse_tiff_orientation(bytes).filter(|o| (1..=8).contains(o)))
                        .unwrap_or(1);
                    let rotated = apply_exif_orientation(decoded, orient);
                    let (ow, oh) = (rotated.width, rotated.height);
                    return Some((rotated, ow, oh, None));
                }
            }
        }
    }

    // 3) 最终回退：原始线性 JPEG 魔数扫描
    if let Some(jpeg) = scan_raw_embedded_jpeg_linear(bytes) {
        if let Ok((img, nw, nh, icc)) = decode_jpeg_for_hint_with_icc(jpeg, true, tier, target_edge_hint) {
            let orient = resolve_embedded_jpeg_orientation(jpeg, bytes, || None);
            let (ow, oh) = orient_dims(nw, nh, orient);
            return Some((apply_exif_orientation(img, orient), ow, oh, icc));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::testdata;

    fn build_tiff_with_orientation(orient: u16) -> Vec<u8> {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(&[0x49, 0x49, 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00]);
        tiff.extend_from_slice(&1u16.to_le_bytes());
        // Tag 0x0112 (Orientation), SHORT (3), count 1, value orient
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&u32::from(orient).to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff
    }

    fn inject_exif_orientation_into_jpeg(jpeg: &[u8], orient: u16) -> Vec<u8> {
        let tiff = build_tiff_with_orientation(orient);
        let mut out = Vec::with_capacity(jpeg.len() + tiff.len() + 10);
        out.extend_from_slice(&jpeg[..2]); // SOI
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn raw_embedded_preview_inherits_outer_tiff_orientation_when_jpeg_lacks_tag() {
        let embedded = testdata::solid_jpeg(32, 16, [200, 120, 60]);
        // 1) 外层 RAW TIFF 标 Orientation=6 (90° CW)，内嵌 JPEG 无 Orientation -> 继承外层方向，宽高对调为 16×32
        let mut raw_outer_rot6 = build_tiff_with_orientation(6);
        raw_outer_rot6.extend_from_slice(&[0u8; 32]);
        raw_outer_rot6.extend_from_slice(&embedded);
        let (img, ow, oh, _) =
            decode_raw_embedded_preview_with_icc(&raw_outer_rot6, ThumbTier::Quality, None)
                .expect("应成功解码外层带 Orientation=6 的内嵌预览");
        assert_eq!((img.width, img.height), (16, 32), "内嵌 JPEG 缺失方向时必须继承外层 RAW Orientation=6");
        assert_eq!((ow, oh), (16, 32));

        // 2) 若内嵌 JPEG 自身显式标注 Orientation=1（相机已预旋像素），绝不二次旋转
        let embedded_orient1 = inject_exif_orientation_into_jpeg(&embedded, 1);
        let mut raw_prerotated = build_tiff_with_orientation(6);
        raw_prerotated.extend_from_slice(&[0u8; 32]);
        raw_prerotated.extend_from_slice(&embedded_orient1);
        let (img2, ow2, oh2, _) =
            decode_raw_embedded_preview_with_icc(&raw_prerotated, ThumbTier::Quality, None)
                .expect("应成功解码内嵌显式 Orientation=1 的预览");
        assert_eq!((img2.width, img2.height), (32, 16), "内嵌 JPEG 显式 Orientation=1 不得被外层覆盖");
        assert_eq!((ow2, oh2), (32, 16));
    }
}
