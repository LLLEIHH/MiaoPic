//! 轨 B 栅格格式解码器（TIFF / JPEG / PNG / WebP → `Linear Display P3 RGBA16F`）。

use std::io::Cursor;
use std::sync::atomic::AtomicBool;

use tiff::ColorType as TiffColorType;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::color_core::{self, ColorCore};
use crate::error::{MiaoError, MiaoResult};

use super::decode::{
    self, extract_exif_orientation, validate_decode_dims, MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM,
};
use super::decode_color::{
    decode_jpeg_cmyk_raw, decode_tiff_raw_with_decoder, open_tiff_decoder, read_tiff_icc,
    resolve_jpeg_rgb_icc, TiffRawPixels,
};
use super::format::ImageFormat;
use super::hdr::HdrLinearImage;
use super::router_hdr::check_cancelled_msg;
use super::track_b::{
    cmyk_profile_label, finish_linear_p3, is_non_srgb_icc, orient_interleaved,
    transform_3ch_to_linear_p3, transform_4ch_to_linear_p3, CANCEL_MSG,
};

pub(super) fn decode_tiff_track_b(
    bytes: &[u8],
    target_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<Option<HdrLinearImage>> {
    let Some(mut dec) = open_tiff_decoder(bytes, MAX_DECODE_ALLOC_BYTES) else {
        return Ok(None);
    };
    let Ok((w, h)) = dec.dimensions() else { return Ok(None) };
    let n = validate_decode_dims(w, h, "TIFF 轨 B")?;
    if n.checked_mul(16).is_none_or(|b| b > MAX_DECODE_ALLOC_BYTES) {
        return Ok(None);
    }
    let icc = read_tiff_icc(&mut dec);
    check_cancelled_msg(cancel, CANCEL_MSG)?;

    let Some(raw_tiff) = decode_tiff_raw_with_decoder(dec, w, h, icc, |ct, icc_opt| {
        let wide_rgb8 = matches!(ct, TiffColorType::RGB(8) | TiffColorType::RGBA(8))
            && is_non_srgb_icc(icc_opt);
        let is_cmyk_or_16 = matches!(
            ct,
            TiffColorType::CMYK(8 | 16)
                | TiffColorType::CMYKA(8 | 16)
                | TiffColorType::RGB(16)
                | TiffColorType::RGBA(16)
        );
        is_cmyk_or_16 || wide_rgb8
    })?
    else {
        return Ok(None);
    };

    let core = ColorCore::global();
    let icc_ref = raw_tiff.icc.as_deref();
    let (rgba_f32, has_alpha, bit_depth, label) = match raw_tiff.pixels {
        TiffRawPixels::Cmyk8 { cmyk, alpha } => {
            let has_a = alpha.is_some();
            let t = core.resolve_cmyk_to_linear_p3_f32(icc_ref).map_err(MiaoError::DecodeFailed)?;
            let rgba = transform_4ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(cmyk[i * 4]) / 255.0,
                    f32::from(cmyk[i * 4 + 1]) / 255.0,
                    f32::from(cmyk[i * 4 + 2]) / 255.0,
                    f32::from(cmyk[i * 4 + 3]) / 255.0,
                ],
                |i| alpha.as_ref().map_or(1.0, |a| f32::from(a[i]) / 255.0),
            )?;
            (rgba, has_a, 8, cmyk_profile_label(icc_ref, 8))
        }
        TiffRawPixels::Cmyk16 { cmyk, alpha } => {
            let has_a = alpha.is_some();
            let t = core.resolve_cmyk_to_linear_p3_f32(icc_ref).map_err(MiaoError::DecodeFailed)?;
            let rgba = transform_4ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(cmyk[i * 4]) / 65535.0,
                    f32::from(cmyk[i * 4 + 1]) / 65535.0,
                    f32::from(cmyk[i * 4 + 2]) / 65535.0,
                    f32::from(cmyk[i * 4 + 3]) / 65535.0,
                ],
                |i| alpha.as_ref().map_or(1.0, |a| f32::from(a[i]) / 65535.0),
            )?;
            (rgba, has_a, 16, cmyk_profile_label(icc_ref, 16))
        }
        TiffRawPixels::Rgb16 { rgb, alpha } => {
            let has_a = alpha.is_some();
            let (t, name) = core.build_rgb_to_linear_p3_f32(icc_ref).map_err(MiaoError::DecodeFailed)?;
            let rgba = transform_3ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(rgb[i * 3]) / 65535.0,
                    f32::from(rgb[i * 3 + 1]) / 65535.0,
                    f32::from(rgb[i * 3 + 2]) / 65535.0,
                ],
                |i| alpha.as_ref().map_or(1.0, |a| f32::from(a[i]) / 65535.0),
            )?;
            (rgba, has_a, 16, format!("{name} (16-bit)"))
        }
        TiffRawPixels::Rgb8 { rgb, alpha } => {
            let has_a = alpha.is_some();
            let (t, name) = core.build_rgb_to_linear_p3_f32(icc_ref).map_err(MiaoError::DecodeFailed)?;
            let rgba = transform_3ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(rgb[i * 3]) / 255.0,
                    f32::from(rgb[i * 3 + 1]) / 255.0,
                    f32::from(rgb[i * 3 + 2]) / 255.0,
                ],
                |i| alpha.as_ref().map_or(1.0, |a| f32::from(a[i]) / 255.0),
            )?;
            (rgba, has_a, 8, name)
        }
    };

    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let (rgba_f32, ow, oh) =
        orient_interleaved(rgba_f32, w, h, 4, extract_exif_orientation(ImageFormat::Tiff, bytes));
    finish_linear_p3(rgba_f32, ow, oh, has_alpha, bit_depth, label, target_edge).map(Some)
}

pub(super) fn decode_jpeg_track_b(
    bytes: &[u8],
    target_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<Option<HdrLinearImage>> {
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_max_width(MAX_DECODE_DIM as usize)
        .set_max_height(MAX_DECODE_DIM as usize);
    let mut probe = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    if probe.decode_headers().is_err() {
        return Ok(None);
    }
    let input_cs = probe.input_colorspace();
    let is_cmyk = matches!(input_cs, Some(ColorSpace::CMYK | ColorSpace::YCCK));
    let icc = resolve_jpeg_rgb_icc(bytes, probe.icc_profile());
    if !is_cmyk && !is_non_srgb_icc(icc.as_deref()) {
        return Ok(None);
    }

    let info = probe.info().ok_or_else(|| MiaoError::DecodeFailed("JPEG 缺少尺寸头".into()))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let n = validate_decode_dims(w, h, "JPEG 轨 B")?;
    if n.checked_mul(16).is_none_or(|b| b > MAX_DECODE_ALLOC_BYTES) {
        return Ok(None);
    }
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let core = ColorCore::global();

    let (rgba_f32, label) = if is_cmyk {
        let is_ycck = matches!(input_cs, Some(ColorSpace::YCCK));
        let (raw, _, _, _) = decode_jpeg_cmyk_raw(bytes, is_ycck, None, MAX_DECODE_DIM)?;
        let t = core.resolve_cmyk_to_linear_p3_f32(icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
        let rgba = transform_4ch_to_linear_p3(
            &*t,
            n,
            |i| [
                f32::from(raw[i * 4]) / 255.0,
                f32::from(raw[i * 4 + 1]) / 255.0,
                f32::from(raw[i * 4 + 2]) / 255.0,
                f32::from(raw[i * 4 + 3]) / 255.0,
            ],
            |_| 1.0,
        )?;
        (rgba, cmyk_profile_label(icc.as_deref(), 8))
    } else {
        let raw = probe
            .decode()
            .map_err(|e| MiaoError::DecodeFailed(format!("广色域 JPEG 解码失败: {e:?}")))?;
        if raw.len() < n * 4 {
            return Ok(None);
        }
        let (t, name) = core.build_rgb_to_linear_p3_f32(icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
        let rgba = transform_3ch_to_linear_p3(
            &*t,
            n,
            |i| [
                f32::from(raw[i * 4]) / 255.0,
                f32::from(raw[i * 4 + 1]) / 255.0,
                f32::from(raw[i * 4 + 2]) / 255.0,
            ],
            |_| 1.0,
        )?;
        (rgba, name)
    };

    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let (rgba_f32, ow, oh) =
        orient_interleaved(rgba_f32, w, h, 4, extract_exif_orientation(ImageFormat::Jpeg, bytes));
    finish_linear_p3(rgba_f32, ow, oh, false, 8, label, target_edge).map(Some)
}

pub(super) fn decode_png_track_b(
    bytes: &[u8],
    target_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<Option<HdrLinearImage>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let Ok(mut reader) = decoder.read_info() else { return Ok(None) };
    let info = reader.info();
    let is_16 = info.bit_depth == png::BitDepth::Sixteen;
    let icc = info
        .icc_profile
        .as_ref()
        .map(|c| c.to_vec())
        .or_else(|| super::hdr::png3::cicp_wide_gamut_icc(info));
    if !is_16 && !is_non_srgb_icc(icc.as_deref()) {
        return Ok(None);
    }
    let (w, h) = (info.width, info.height);
    let n = validate_decode_dims(w, h, "PNG 轨 B")?;
    if n.checked_mul(16).is_none_or(|b| b > MAX_DECODE_ALLOC_BYTES) {
        return Ok(None);
    }
    let Some(buf_len) = reader.output_buffer_size() else { return Ok(None) };
    if buf_len > MAX_DECODE_ALLOC_BYTES {
        return Ok(None);
    }
    check_cancelled_msg(cancel, CANCEL_MSG)?;

    let mut raw = vec![0u8; buf_len];
    let frame = reader
        .next_frame(&mut raw)
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 轨 B 解码失败: {e}")))?;
    let used = &raw[..frame.buffer_size()];
    let (t, name) = ColorCore::global()
        .build_rgb_to_linear_p3_f32(icc.as_deref())
        .map_err(MiaoError::DecodeFailed)?;

    let (rgba_f32, has_alpha, bit_depth, label) = match (frame.bit_depth, frame.color_type) {
        (png::BitDepth::Sixteen, png::ColorType::Rgb | png::ColorType::Rgba) => {
            let has_a = frame.color_type == png::ColorType::Rgba;
            let stride = if has_a { 8 } else { 6 };
            if used.len() < n * stride {
                return Ok(None);
            }
            let rd = |o: usize| f32::from(u16::from_be_bytes([used[o], used[o + 1]])) / 65535.0;
            let rgba = transform_3ch_to_linear_p3(
                &*t,
                n,
                |i| [rd(i * stride), rd(i * stride + 2), rd(i * stride + 4)],
                |i| if has_a { rd(i * stride + 6) } else { 1.0 },
            )?;
            (rgba, has_a, 16, format!("{name} (16-bit)"))
        }
        (png::BitDepth::Eight, png::ColorType::Rgb | png::ColorType::Rgba) => {
            let has_a = frame.color_type == png::ColorType::Rgba;
            let stride = if has_a { 4 } else { 3 };
            if used.len() < n * stride {
                return Ok(None);
            }
            let rgba = transform_3ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(used[i * stride]) / 255.0,
                    f32::from(used[i * stride + 1]) / 255.0,
                    f32::from(used[i * stride + 2]) / 255.0,
                ],
                |i| if has_a { f32::from(used[i * stride + 3]) / 255.0 } else { 1.0 },
            )?;
            (rgba, has_a, 8, name)
        }
        _ => return Ok(None),
    };

    drop(raw);
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let (rgba_f32, ow, oh) =
        orient_interleaved(rgba_f32, w, h, 4, extract_exif_orientation(ImageFormat::Png, bytes));
    finish_linear_p3(rgba_f32, ow, oh, has_alpha, bit_depth, label, target_edge).map(Some)
}

pub(super) fn decode_webp_track_b(
    bytes: &[u8],
    target_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<Option<HdrLinearImage>> {
    let icc = color_core::extract_webp_icc(bytes);
    if !is_non_srgb_icc(icc.as_deref()) {
        return Ok(None);
    }
    let img = decode::decode_webp_fast(bytes)?;
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let n = (img.width as usize) * (img.height as usize);
    if n.checked_mul(16).is_none_or(|b| b > MAX_DECODE_ALLOC_BYTES) {
        return Ok(None);
    }
    let (t, name) = ColorCore::global()
        .build_rgb_to_linear_p3_f32(icc.as_deref())
        .map_err(MiaoError::DecodeFailed)?;
    let (w, h, has_alpha) = (img.width, img.height, img.has_alpha);
    let rgba_f32 = transform_3ch_to_linear_p3(
        &*t,
        n,
        |i| [
            f32::from(img.rgba[i * 4]) / 255.0,
            f32::from(img.rgba[i * 4 + 1]) / 255.0,
            f32::from(img.rgba[i * 4 + 2]) / 255.0,
        ],
        |i| f32::from(img.rgba[i * 4 + 3]) / 255.0,
    )?;
    drop(img);
    let (rgba_f32, ow, oh) = orient_interleaved(
        rgba_f32,
        w,
        h,
        4,
        extract_exif_orientation(ImageFormat::WebP, bytes),
    );
    finish_linear_p3(rgba_f32, ow, oh, has_alpha, 8, name, target_edge).map(Some)
}
