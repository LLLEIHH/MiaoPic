//! CMYK / YCCK JPEG 与 CMYK / 16-bit / ICC TIFF 的共享底层解码与 `moxcms` 色彩管理辅助。

use std::io::Cursor;
use std::ops::ControlFlow;

use tiff::decoder::{Decoder as TiffDecoder, DecodingResult, Limits as TiffLimits};
use tiff::tags::Tag;
use tiff::ColorType as TiffColorType;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::color_core::{self, ColorCore};
use crate::error::{MiaoError, MiaoResult};

use super::decode::{
    for_each_jpeg_marker, scan_jpeg_headers_once, validate_decode_dims, DecodedImage,
    MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM,
};

/// 检测 JPEG 流中是否存在 Adobe APP14 标记（Photoshop 导出的 CMYK JPEG 采用反相油墨 `255 - ink`）。
pub(crate) fn has_adobe_app14(bytes: &[u8]) -> bool {
    let mut found = false;
    for_each_jpeg_marker(bytes, |seg| {
        if seg.marker == 0xEE && seg.payload.len() >= 12 && seg.payload.starts_with(b"Adobe") {
            found = true;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    found
}

pub(crate) type RawCmykJpeg = (Vec<u8>, u32, u32, Option<Vec<u8>>);

/// 原样解码 CMYK / YCCK JPEG 为正向油墨 `CMYK8`（4 bytes/px，`0 = 0%`, `255 = 100%`），
/// 统一处理 Adobe APP14 YCCK 逆矩阵与 CMYK 反相（供轨 A、轨 B、像素吸管与超大瓦片共用）。
pub(crate) fn decode_jpeg_cmyk_raw(
    bytes: &[u8],
    is_ycck: bool,
    known_app14: Option<bool>,
    max_dim: u32,
) -> MiaoResult<RawCmykJpeg> {
    let max_pixels = (max_dim as usize).saturating_mul(max_dim as usize);
    if scan_jpeg_headers_once(bytes).is_progressive_bomb_with_limits(
        max_dim,
        max_pixels,
        MAX_DECODE_ALLOC_BYTES,
    ) {
        return Err(MiaoError::DecodeFailed(
            "CMYK JPEG 渐进式扫描像素数超出安全上限，已拒绝解码".into(),
        ));
    }
    let target_cs = if is_ycck { ColorSpace::YCCK } else { ColorSpace::CMYK };
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(target_cs)
        .set_max_width(max_dim as usize)
        .set_max_height(max_dim as usize);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers()
        .map_err(|e| MiaoError::DecodeFailed(format!("CMYK JPEG 头部解析失败: {e:?}")))?;
    let info = dec
        .info()
        .ok_or_else(|| MiaoError::DecodeFailed("CMYK JPEG 缺少尺寸头".into()))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let px_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| MiaoError::DecodeFailed("CMYK JPEG 尺寸溢出".into()))?;
    let expected = px_count
        .checked_mul(4)
        .ok_or_else(|| MiaoError::DecodeFailed("CMYK JPEG 缓冲大小溢出".into()))?;
    let zune_icc = dec.icc_profile().filter(|v| !v.is_empty());

    let mut raw = dec
        .decode()
        .map_err(|e| MiaoError::DecodeFailed(format!("CMYK JPEG 解码失败: {e:?}")))?;
    if raw.len() < expected {
        return Err(MiaoError::DecodeFailed(format!(
            "CMYK JPEG 像素长度不足：期望 {expected}，实际 {}",
            raw.len()
        )));
    }
    raw.truncate(expected);

    if is_ycck {
        // Adobe APP14 YCCK: (Y, Cb, Cr) 编码正向 (C_ink, M_ink, Y_ink)，第 4 通道 K 反相存储 (255 - K_ink)
        for px in raw.chunks_exact_mut(4) {
            let y = f32::from(px[0]);
            let cb = f32::from(px[1]) - 128.0;
            let cr = f32::from(px[2]) - 128.0;
            px[0] = (y + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
            px[1] = (y - 0.344_136 * cb - 0.714_136 * cr).round().clamp(0.0, 255.0) as u8;
            px[2] = (y + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
            px[3] = !px[3];
        }
    } else if known_app14.unwrap_or_else(|| has_adobe_app14(bytes)) {
        // Adobe APP14 CMYK: 4 通道均按 255 - ink 反相存储
        for b in &mut raw {
            *b = !*b;
        }
    }

    Ok((raw, w, h, zune_icc))
}

pub(crate) fn decode_jpeg_cmyk_or_ycck_with_app14(
    bytes: &[u8],
    is_ycck: bool,
    known_app14: Option<bool>,
    known_icc: Option<Option<Vec<u8>>>,
) -> MiaoResult<DecodedImage> {
    let (raw, w, h, zune_icc) = decode_jpeg_cmyk_raw(bytes, is_ycck, known_app14, MAX_DECODE_DIM)?;
    validate_decode_dims(w, h, "CMYK JPEG")?;
    let embedded_icc = known_icc.unwrap_or_else(|| {
        zune_icc.or_else(|| color_core::extract_jpeg_icc_and_exif_adobe_rgb(bytes).0)
    });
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

/// 统一构造带字节预算上限的 `tiff::Decoder`（消除多处重复 `TiffLimits` 初始化）。
pub(crate) fn open_tiff_decoder(
    bytes: &[u8],
    max_buf_bytes: usize,
) -> Option<TiffDecoder<Cursor<&[u8]>>> {
    let mut limits = TiffLimits::default();
    limits.decoding_buffer_size = max_buf_bytes;
    limits.intermediate_buffer_size = max_buf_bytes;
    limits.ifd_value_size = 32 * 1024 * 1024;
    TiffDecoder::new(Cursor::new(bytes)).ok().map(|d| d.with_limits(limits))
}

/// 从已打开的 `TiffDecoder` 读取 Tag `34675` 内嵌 ICC Profile。
pub(crate) fn read_tiff_icc(dec: &mut TiffDecoder<Cursor<&[u8]>>) -> Option<Vec<u8>> {
    dec.find_tag_unsigned_vec::<u8>(Tag::Unknown(34675))
        .ok()
        .flatten()
        .filter(|v| !v.is_empty())
}

/// 将交错带 Alpha 的像素数组拆分为 `(color_channels, alpha)`（例如 `CMYKA -> (CMYK, A)`、`RGBA -> (RGB, A)`）。
pub(crate) fn split_interleaved_alpha<T: Copy>(
    raw: &[T],
    px_count: usize,
    color_ch: usize,
) -> (Vec<T>, Vec<T>) {
    let stride = color_ch + 1;
    let mut color = Vec::with_capacity(px_count * color_ch);
    let mut alpha = Vec::with_capacity(px_count);
    for px in raw[..px_count * stride].chunks_exact(stride) {
        color.extend_from_slice(&px[..color_ch]);
        alpha.push(px[color_ch]);
    }
    (color, alpha)
}

/// CMYK / 16-bit / 8-bit TIFF 的共享原样解码输出（供轨 A、轨 B 与像素吸管共用）。
pub(crate) enum TiffRawPixels {
    Cmyk8 { cmyk: Vec<u8>, alpha: Option<Vec<u8>> },
    Cmyk16 { cmyk: Vec<u16>, alpha: Option<Vec<u16>> },
    Rgb16 { rgb: Vec<u16>, alpha: Option<Vec<u16>> },
    Rgb8 { rgb: Vec<u8>, alpha: Option<Vec<u8>> },
}

pub(crate) struct DecodedTiffRaw {
    pub width: u32,
    pub height: u32,
    pub icc: Option<Vec<u8>>,
    pub pixels: TiffRawPixels,
}

/// 从已打开的 `TiffDecoder` 原样解出 CMYK/CMYKA/RGB/RGBA（8/16-bit）像素平面；
/// 调用方通过 `accept(colortype, icc)` 在读取像素前过滤不关心的色彩类型。
pub(crate) fn decode_tiff_raw_with_decoder(
    mut dec: TiffDecoder<Cursor<&[u8]>>,
    w: u32,
    h: u32,
    icc: Option<Vec<u8>>,
    accept: impl FnOnce(TiffColorType, Option<&[u8]>) -> bool,
) -> MiaoResult<Option<DecodedTiffRaw>> {
    let Ok(ct) = dec.colortype() else {
        return Ok(None);
    };
    if !matches!(
        ct,
        TiffColorType::CMYK(8 | 16)
            | TiffColorType::CMYKA(8 | 16)
            | TiffColorType::RGB(8 | 16)
            | TiffColorType::RGBA(8 | 16)
    ) || !accept(ct, icc.as_deref())
    {
        return Ok(None);
    }

    let px_count = validate_decode_dims(w, h, "TIFF")?;
    let is_cmyk = matches!(ct, TiffColorType::CMYK(_) | TiffColorType::CMYKA(_));
    let decoded = match dec.read_image() {
        Ok(res) => res,
        Err(e) if is_cmyk => {
            return Err(MiaoError::DecodeFailed(format!("CMYK TIFF 解码失败: {e}")));
        }
        Err(_) => return Ok(None),
    };

    let pixels = match (ct, decoded) {
        (TiffColorType::CMYK(8), DecodingResult::U8(mut raw)) => {
            if raw.len() < px_count * 4 {
                return Err(MiaoError::DecodeFailed("CMYK8 TIFF 像素缓冲不足".into()));
            }
            raw.truncate(px_count * 4);
            TiffRawPixels::Cmyk8 { cmyk: raw, alpha: None }
        }
        (TiffColorType::CMYKA(8), DecodingResult::U8(raw)) => {
            if raw.len() < px_count * 5 {
                return Err(MiaoError::DecodeFailed("CMYKA8 TIFF 像素缓冲不足".into()));
            }
            let (cmyk, alpha) = split_interleaved_alpha(&raw, px_count, 4);
            TiffRawPixels::Cmyk8 { cmyk, alpha: Some(alpha) }
        }
        (TiffColorType::CMYK(16), DecodingResult::U16(mut raw)) => {
            if raw.len() < px_count * 4 {
                return Err(MiaoError::DecodeFailed("CMYK16 TIFF 像素缓冲不足".into()));
            }
            raw.truncate(px_count * 4);
            TiffRawPixels::Cmyk16 { cmyk: raw, alpha: None }
        }
        (TiffColorType::CMYKA(16), DecodingResult::U16(raw)) => {
            if raw.len() < px_count * 5 {
                return Err(MiaoError::DecodeFailed("CMYKA16 TIFF 像素缓冲不足".into()));
            }
            let (cmyk, alpha) = split_interleaved_alpha(&raw, px_count, 4);
            TiffRawPixels::Cmyk16 { cmyk, alpha: Some(alpha) }
        }
        (TiffColorType::CMYK(8) | TiffColorType::CMYKA(8), _) => {
            return Err(MiaoError::DecodeFailed("CMYK8 TIFF 样本类型不匹配".into()));
        }
        (TiffColorType::CMYK(16) | TiffColorType::CMYKA(16), _) => {
            return Err(MiaoError::DecodeFailed("CMYK16 TIFF 样本类型不匹配".into()));
        }
        (TiffColorType::RGB(16), DecodingResult::U16(mut raw)) if raw.len() >= px_count * 3 => {
            raw.truncate(px_count * 3);
            TiffRawPixels::Rgb16 { rgb: raw, alpha: None }
        }
        (TiffColorType::RGBA(16), DecodingResult::U16(raw)) if raw.len() >= px_count * 4 => {
            let (rgb, alpha) = split_interleaved_alpha(&raw, px_count, 3);
            TiffRawPixels::Rgb16 { rgb, alpha: Some(alpha) }
        }
        (TiffColorType::RGB(8), DecodingResult::U8(mut raw)) if raw.len() >= px_count * 3 => {
            raw.truncate(px_count * 3);
            TiffRawPixels::Rgb8 { rgb: raw, alpha: None }
        }
        (TiffColorType::RGBA(8), DecodingResult::U8(raw)) if raw.len() >= px_count * 4 => {
            let (rgb, alpha) = split_interleaved_alpha(&raw, px_count, 3);
            TiffRawPixels::Rgb8 { rgb, alpha: Some(alpha) }
        }
        _ => return Ok(None),
    };

    Ok(Some(DecodedTiffRaw { width: w, height: h, icc, pixels }))
}

/// 复用已打开的 `TiffDecoder` 与已读 ICC/尺寸直接完成 TIFF 像素色彩管理解码（单次打开 TIFF 零重复解析）。
pub(crate) fn try_decode_tiff_color_managed_with_decoder(
    dec: TiffDecoder<Cursor<&[u8]>>,
    w: u32,
    h: u32,
    icc: Option<Vec<u8>>,
) -> MiaoResult<(Option<DecodedImage>, Option<Vec<u8>>)> {
    let fallback_icc = icc.clone();
    let Some(raw) = decode_tiff_raw_with_decoder(dec, w, h, icc, |_, _| true)? else {
        return Ok((None, fallback_icc));
    };
    let px_count = (raw.width as usize) * (raw.height as usize);
    let icc_opt = raw.icc;

    match raw.pixels {
        TiffRawPixels::Rgb8 { rgb, alpha } => {
            let has_alpha = alpha.is_some();
            let mut rgba = Vec::with_capacity(px_count * 4);
            match alpha {
                Some(a) => {
                    for (c, &av) in rgb.chunks_exact(3).zip(&a) {
                        rgba.extend_from_slice(&[c[0], c[1], c[2], av]);
                    }
                }
                None => {
                    for c in rgb.chunks_exact(3) {
                        rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
                    }
                }
            }
            Ok((Some(DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?), icc_opt))
        }
        TiffRawPixels::Cmyk8 { cmyk, alpha } => {
            let has_alpha = alpha.is_some();
            let rgba = color_core::convert_cmyk8_to_srgb8(&cmyk, alpha.as_deref(), icc_opt.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            Ok((Some(DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?), None))
        }
        TiffRawPixels::Cmyk16 { cmyk, alpha } => {
            let has_alpha = alpha.is_some();
            let alpha8: Option<Vec<u8>> =
                alpha.map(|a| a.into_iter().map(|v| (v >> 8) as u8).collect());
            let rgba =
                color_core::convert_cmyk16_to_srgb8(&cmyk, alpha8.as_deref(), icc_opt.as_deref())
                    .map_err(MiaoError::DecodeFailed)?;
            Ok((Some(DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?), None))
        }
        TiffRawPixels::Rgb16 { rgb, alpha } => {
            let has_alpha = alpha.is_some();
            let rgba = match alpha {
                Some(a) => color_core::convert_rgb16_to_srgb8(
                    &rgb,
                    px_count,
                    icc_opt.as_deref(),
                    |i| (a[i] >> 8) as u8,
                ),
                None => color_core::convert_rgb16_to_srgb8(
                    &rgb,
                    px_count,
                    icc_opt.as_deref(),
                    |_| 255,
                ),
            }
            .map_err(MiaoError::DecodeFailed)?;
            Ok((Some(DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?), None))
        }
    }
}
