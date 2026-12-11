//! CMYK / YCCK JPEG 与 CMYK / 16-bit / ICC TIFF 的 `moxcms` 色彩管理解码器。

use std::io::Cursor;

use tiff::decoder::{Decoder as TiffDecoder, DecodingResult, Limits as TiffLimits};
use tiff::tags::Tag;
use tiff::ColorType as TiffColorType;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::color_core::{self, ColorCore};
use crate::error::{MiaoError, MiaoResult};

use super::decode::{
    validate_decode_dims, DecodedImage, MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM,
};

/// 检测 JPEG 流中是否存在 Adobe APP14 标记（Photoshop 导出的 CMYK JPEG 采用反相油墨 `255 - ink`）。
pub(crate) fn has_adobe_app14(bytes: &[u8]) -> bool {
    if bytes.len() < 16 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return false;
    }
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            break;
        }
        if marker == 0xEE && seg_len >= 14 && &bytes[pos + 2..pos + 7] == b"Adobe" {
            return true;
        }
        pos += seg_len;
    }
    false
}

/// 经 `zune-jpeg` 原样解出 4 通道 CMYK / YCCK 并通过 `moxcms` 转换为 `sRGB RGBA8`。
pub(crate) fn decode_jpeg_cmyk_or_ycck(bytes: &[u8], is_ycck: bool) -> MiaoResult<DecodedImage> {
    let target_cs = if is_ycck { ColorSpace::YCCK } else { ColorSpace::CMYK };
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(target_cs)
        .set_max_width(MAX_DECODE_DIM as usize)
        .set_max_height(MAX_DECODE_DIM as usize);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers()
        .map_err(|e| MiaoError::DecodeFailed(format!("CMYK JPEG 头部解析失败: {e:?}")))?;
    let info = dec
        .info()
        .ok_or_else(|| MiaoError::DecodeFailed("CMYK JPEG 缺少尺寸头".into()))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let px_count = validate_decode_dims(w, h, "CMYK JPEG")?;
    let (embedded_icc, _) = color_core::extract_jpeg_icc_and_exif_adobe_rgb(bytes);

    let mut raw = dec
        .decode()
        .map_err(|e| MiaoError::DecodeFailed(format!("CMYK JPEG 解码失败: {e:?}")))?;
    let expected = px_count
        .checked_mul(4)
        .ok_or_else(|| MiaoError::DecodeFailed("CMYK JPEG 缓冲大小溢出".into()))?;
    if raw.len() < expected {
        return Err(MiaoError::DecodeFailed(format!(
            "CMYK JPEG 像素长度不足：期望 {expected}，实际 {}",
            raw.len()
        )));
    }
    raw.truncate(expected);

    if is_ycck {
        // Adobe APP14 YCCK: (Y, Cb, Cr) 编码的是正向 (C_ink, M_ink, Y_ink)，第 4 通道 K 反相存储 (255 - K_ink)
        for px in raw.chunks_exact_mut(4) {
            let y = f32::from(px[0]);
            let cb = f32::from(px[1]) - 128.0;
            let cr = f32::from(px[2]) - 128.0;
            px[0] = (y + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
            px[1] = (y - 0.344_136 * cb - 0.714_136 * cr).round().clamp(0.0, 255.0) as u8;
            px[2] = (y + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
            px[3] = !px[3];
        }
    } else if has_adobe_app14(bytes) {
        // Adobe APP14 CMYK: 4 通道均按 255 - ink 反相存储
        for b in &mut raw {
            *b = !*b;
        }
    }

    let rgba = color_core::convert_cmyk8_to_srgb8(&raw, None, embedded_icc.as_deref())
        .map_err(MiaoError::DecodeFailed)?;
    DecodedImage::new_opaque(w, h, rgba)
}

/// 提取 JPEG 的有效 RGB ICC：优先 `APP2 ICC_PROFILE`，缺失时回退 EXIF `Uncalibrated + R03` (Adobe RGB)。
pub(crate) fn resolve_jpeg_rgb_icc(bytes: &[u8], zune_icc: Option<Vec<u8>>) -> Option<Vec<u8>> {
    if let Some(icc) = zune_icc.filter(|b| !b.is_empty()) {
        return Some(icc);
    }
    let (app2_icc, exif_adobe) = color_core::extract_jpeg_icc_and_exif_adobe_rgb(bytes);
    if app2_icc.is_some() {
        return app2_icc;
    }
    if exif_adobe {
        let adobe = ColorCore::global().adobe_rgb_icc_bytes();
        if !adobe.is_empty() {
            return Some(adobe.to_vec());
        }
    }
    None
}

/// 尝试原生解码 CMYK 8/16-bit 或 16-bit RGB/RGBA TIFF（经 `moxcms` 转 `sRGB RGBA8`），
/// 常规 8-bit RGB/Gray TIFF 返回 `Ok(None)` 并附带 Tag `34675` 内嵌 ICC 交由调用方继续处理。
pub(crate) fn try_decode_tiff_color_managed(
    bytes: &[u8],
) -> MiaoResult<(Option<DecodedImage>, Option<Vec<u8>>)> {
    let mut limits = TiffLimits::default();
    limits.decoding_buffer_size = MAX_DECODE_ALLOC_BYTES;
    limits.intermediate_buffer_size = MAX_DECODE_ALLOC_BYTES;
    limits.ifd_value_size = 32 * 1024 * 1024;

    let Ok(mut dec) = TiffDecoder::new(Cursor::new(bytes)).map(|d| d.with_limits(limits)) else {
        return Ok((None, None));
    };
    let Ok((w, h)) = dec.dimensions() else {
        return Ok((None, None));
    };
    let px_count = validate_decode_dims(w, h, "TIFF")?;

    let icc = dec
        .find_tag_unsigned_vec::<u8>(Tag::Unknown(34675))
        .ok()
        .flatten()
        .filter(|v| !v.is_empty());

    let Ok(colortype) = dec.colortype() else {
        return Ok((None, icc));
    };

    match colortype {
        TiffColorType::CMYK(8) | TiffColorType::CMYKA(8) => {
            let has_alpha = matches!(colortype, TiffColorType::CMYKA(_));
            let res = dec
                .read_image()
                .map_err(|e| MiaoError::DecodeFailed(format!("CMYK TIFF 解码失败: {e}")))?;
            let DecodingResult::U8(raw) = res else {
                return Err(MiaoError::DecodeFailed("CMYK8 TIFF 样本类型不匹配".into()));
            };
            let rgba = if has_alpha {
                if raw.len() < px_count * 5 {
                    return Err(MiaoError::DecodeFailed("CMYKA8 TIFF 像素缓冲不足".into()));
                }
                let mut cmyk = Vec::with_capacity(px_count * 4);
                let mut alpha = Vec::with_capacity(px_count);
                for px in raw[..px_count * 5].chunks_exact(5) {
                    cmyk.extend_from_slice(&px[..4]);
                    alpha.push(px[4]);
                }
                color_core::convert_cmyk8_to_srgb8(&cmyk, Some(&alpha), icc.as_deref())
                    .map_err(MiaoError::DecodeFailed)?
            } else {
                if raw.len() < px_count * 4 {
                    return Err(MiaoError::DecodeFailed("CMYK8 TIFF 像素缓冲不足".into()));
                }
                color_core::convert_cmyk8_to_srgb8(&raw[..px_count * 4], None, icc.as_deref())
                    .map_err(MiaoError::DecodeFailed)?
            };
            Ok((Some(DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?), None))
        }
        TiffColorType::CMYK(16) | TiffColorType::CMYKA(16) => {
            let has_alpha = matches!(colortype, TiffColorType::CMYKA(_));
            let res = dec
                .read_image()
                .map_err(|e| MiaoError::DecodeFailed(format!("CMYK16 TIFF 解码失败: {e}")))?;
            let DecodingResult::U16(raw) = res else {
                return Err(MiaoError::DecodeFailed("CMYK16 TIFF 样本类型不匹配".into()));
            };
            let rgba = if has_alpha {
                if raw.len() < px_count * 5 {
                    return Err(MiaoError::DecodeFailed("CMYKA16 TIFF 像素缓冲不足".into()));
                }
                let mut cmyk = Vec::with_capacity(px_count * 4);
                let mut alpha = Vec::with_capacity(px_count);
                for px in raw[..px_count * 5].chunks_exact(5) {
                    cmyk.extend_from_slice(&px[..4]);
                    alpha.push((px[4] >> 8) as u8);
                }
                color_core::convert_cmyk16_to_srgb8(&cmyk, Some(&alpha), icc.as_deref())
                    .map_err(MiaoError::DecodeFailed)?
            } else {
                if raw.len() < px_count * 4 {
                    return Err(MiaoError::DecodeFailed("CMYK16 TIFF 像素缓冲不足".into()));
                }
                color_core::convert_cmyk16_to_srgb8(&raw[..px_count * 4], None, icc.as_deref())
                    .map_err(MiaoError::DecodeFailed)?
            };
            Ok((Some(DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?), None))
        }
        TiffColorType::RGB(16) | TiffColorType::RGBA(16) => {
            let has_alpha = matches!(colortype, TiffColorType::RGBA(_));
            let Ok(DecodingResult::U16(raw)) = dec.read_image() else {
                return Ok((None, icc));
            };
            let rgba = if has_alpha {
                if raw.len() < px_count * 4 {
                    return Ok((None, icc));
                }
                let mut rgb16 = Vec::with_capacity(px_count * 3);
                let mut alpha = Vec::with_capacity(px_count);
                for px in raw[..px_count * 4].chunks_exact(4) {
                    rgb16.extend_from_slice(&px[..3]);
                    alpha.push((px[3] >> 8) as u8);
                }
                color_core::convert_rgb16_to_srgb8(&rgb16, px_count, icc.as_deref(), |i| alpha[i])
                    .map_err(MiaoError::DecodeFailed)?
            } else {
                if raw.len() < px_count * 3 {
                    return Ok((None, icc));
                }
                color_core::convert_rgb16_to_srgb8(&raw[..px_count * 3], px_count, icc.as_deref(), |_| 255)
                    .map_err(MiaoError::DecodeFailed)?
            };
            Ok((Some(DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?), None))
        }
        _ => Ok((None, icc)),
    }
}
