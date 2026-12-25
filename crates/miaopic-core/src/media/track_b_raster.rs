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
use super::resize::fit_dimensions;
use super::router_hdr::check_cancelled_msg;
use super::track_b::{
    cmyk_profile_label, finish_linear_p3_rgba16f, is_non_srgb_icc, orient_interleaved,
    transform_3ch_to_linear_p3_rgba16f, transform_4ch_to_linear_p3_rgba16f, CANCEL_MSG,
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
    let _n = validate_decode_dims(w, h, "TIFF 轨 B")?;
    let (tw, th) = fit_dimensions(w, h, target_edge);
    if (tw as usize).checked_mul(th as usize).and_then(|p| p.checked_mul(8)).is_none_or(|b| b > MAX_DECODE_ALLOC_BYTES) {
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
    let (rgba16f, bit_depth, label) = match raw_tiff.pixels {
        TiffRawPixels::Cmyk8 { cmyk, alpha } => {
            let has_a = alpha.is_some();
            let t = core.resolve_cmyk_to_linear_p3_f32(icc_ref).map_err(MiaoError::DecodeFailed)?;
            let buf = transform_4ch_to_linear_p3_rgba16f(
                &*t,
                w,
                h,
                tw,
                th,
                has_a,
                |i| [
                    f32::from(cmyk[i * 4]) / 255.0,
                    f32::from(cmyk[i * 4 + 1]) / 255.0,
                    f32::from(cmyk[i * 4 + 2]) / 255.0,
                    f32::from(cmyk[i * 4 + 3]) / 255.0,
                ],
                |i| alpha.as_ref().map_or(1.0, |a| f32::from(a[i]) / 255.0),
            )?;
            (buf, 8, cmyk_profile_label(icc_ref, 8))
        }
        TiffRawPixels::Cmyk16 { cmyk, alpha } => {
            let has_a = alpha.is_some();
            let t = core.resolve_cmyk_to_linear_p3_f32(icc_ref).map_err(MiaoError::DecodeFailed)?;
            let buf = transform_4ch_to_linear_p3_rgba16f(
                &*t,
                w,
                h,
                tw,
                th,
                has_a,
                |i| [
                    f32::from(cmyk[i * 4]) / 65535.0,
                    f32::from(cmyk[i * 4 + 1]) / 65535.0,
                    f32::from(cmyk[i * 4 + 2]) / 65535.0,
                    f32::from(cmyk[i * 4 + 3]) / 65535.0,
                ],
                |i| alpha.as_ref().map_or(1.0, |a| f32::from(a[i]) / 65535.0),
            )?;
            (buf, 16, cmyk_profile_label(icc_ref, 16))
        }
        TiffRawPixels::Rgb16 { rgb, alpha } => {
            let has_a = alpha.is_some();
            let (t, name) = core.build_rgb_to_linear_p3_f32(icc_ref).map_err(MiaoError::DecodeFailed)?;
            let buf = transform_3ch_to_linear_p3_rgba16f(
                &*t,
                w,
                h,
                tw,
                th,
                has_a,
                |i| [
                    f32::from(rgb[i * 3]) / 65535.0,
                    f32::from(rgb[i * 3 + 1]) / 65535.0,
                    f32::from(rgb[i * 3 + 2]) / 65535.0,
                ],
                |i| alpha.as_ref().map_or(1.0, |a| f32::from(a[i]) / 65535.0),
            )?;
            (buf, 16, format!("{name} (16-bit)"))
        }
        TiffRawPixels::Rgb8 { rgb, alpha } => {
            let has_a = alpha.is_some();
            let (t, name) = core.build_rgb_to_linear_p3_f32(icc_ref).map_err(MiaoError::DecodeFailed)?;
            let buf = transform_3ch_to_linear_p3_rgba16f(
                &*t,
                w,
                h,
                tw,
                th,
                has_a,
                |i| [
                    f32::from(rgb[i * 3]) / 255.0,
                    f32::from(rgb[i * 3 + 1]) / 255.0,
                    f32::from(rgb[i * 3 + 2]) / 255.0,
                ],
                |i| alpha.as_ref().map_or(1.0, |a| f32::from(a[i]) / 255.0),
            )?;
            (buf, 8, name)
        }
    };

    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let (rgba16f, ow, oh) =
        orient_interleaved(rgba16f, tw, th, 4, extract_exif_orientation(ImageFormat::Tiff, bytes));
    Ok(Some(finish_linear_p3_rgba16f(rgba16f, ow, oh, bit_depth, label)))
}

pub(super) fn decode_jpeg_track_b(
    bytes: &[u8],
    target_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<Option<HdrLinearImage>> {
    if decode::scan_jpeg_headers_once(bytes).is_progressive_bomb() {
        return Err(MiaoError::DecodeFailed(
            "JPEG 轨 B 渐进式扫描像素数超出安全上限，已拒绝解码".into(),
        ));
    }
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
    let (tw, th) = fit_dimensions(w, h, target_edge);
    if (tw as usize).checked_mul(th as usize).and_then(|p| p.checked_mul(8)).is_none_or(|b| b > MAX_DECODE_ALLOC_BYTES) {
        return Ok(None);
    }
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let core = ColorCore::global();

    let (rgba16f, label) = if is_cmyk {
        let is_ycck = matches!(input_cs, Some(ColorSpace::YCCK));
        let (raw, _, _, _) = decode_jpeg_cmyk_raw(bytes, is_ycck, None, MAX_DECODE_DIM)?;
        let t = core.resolve_cmyk_to_linear_p3_f32(icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
        let buf = transform_4ch_to_linear_p3_rgba16f(
            &*t,
            w,
            h,
            tw,
            th,
            false,
            |i| [
                f32::from(raw[i * 4]) / 255.0,
                f32::from(raw[i * 4 + 1]) / 255.0,
                f32::from(raw[i * 4 + 2]) / 255.0,
                f32::from(raw[i * 4 + 3]) / 255.0,
            ],
            |_| 1.0,
        )?;
        (buf, cmyk_profile_label(icc.as_deref(), 8))
    } else {
        let raw = probe
            .decode()
            .map_err(|e| MiaoError::DecodeFailed(format!("广色域 JPEG 解码失败: {e:?}")))?;
        if raw.len() < n * 4 {
            return Ok(None);
        }
        let (t, name) = core.build_rgb_to_linear_p3_f32(icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
        let buf = transform_3ch_to_linear_p3_rgba16f(
            &*t,
            w,
            h,
            tw,
            th,
            false,
            |i| [
                f32::from(raw[i * 4]) / 255.0,
                f32::from(raw[i * 4 + 1]) / 255.0,
                f32::from(raw[i * 4 + 2]) / 255.0,
            ],
            |_| 1.0,
        )?;
        (buf, name)
    };

    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let (rgba16f, ow, oh) =
        orient_interleaved(rgba16f, tw, th, 4, extract_exif_orientation(ImageFormat::Jpeg, bytes));
    Ok(Some(finish_linear_p3_rgba16f(rgba16f, ow, oh, 8, label)))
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
    let (tw, th) = fit_dimensions(w, h, target_edge);
    if (tw as usize).checked_mul(th as usize).and_then(|p| p.checked_mul(8)).is_none_or(|b| b > MAX_DECODE_ALLOC_BYTES) {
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

    let (rgba16f, bit_depth, label) = match (frame.bit_depth, frame.color_type) {
        (png::BitDepth::Sixteen, png::ColorType::Rgb | png::ColorType::Rgba) => {
            let has_a = frame.color_type == png::ColorType::Rgba;
            let stride = if has_a { 8 } else { 6 };
            if used.len() < n * stride {
                return Ok(None);
            }
            let rd = |o: usize| f32::from(u16::from_be_bytes([used[o], used[o + 1]])) / 65535.0;
            let buf = transform_3ch_to_linear_p3_rgba16f(
                &*t,
                w,
                h,
                tw,
                th,
                has_a,
                |i| [rd(i * stride), rd(i * stride + 2), rd(i * stride + 4)],
                |i| if has_a { rd(i * stride + 6) } else { 1.0 },
            )?;
            (buf, 16, format!("{name} (16-bit)"))
        }
        (png::BitDepth::Sixteen, png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha) => {
            let has_a = frame.color_type == png::ColorType::GrayscaleAlpha;
            let stride = if has_a { 4 } else { 2 };
            if used.len() < n * stride {
                return Ok(None);
            }
            let rd = |o: usize| f32::from(u16::from_be_bytes([used[o], used[o + 1]])) / 65535.0;
            let buf = transform_3ch_to_linear_p3_rgba16f(
                &*t,
                w,
                h,
                tw,
                th,
                has_a,
                |i| {
                    let g = rd(i * stride);
                    [g, g, g]
                },
                |i| if has_a { rd(i * stride + 2) } else { 1.0 },
            )?;
            (buf, 16, format!("{name} (16-bit)"))
        }
        (png::BitDepth::Eight, png::ColorType::Rgb | png::ColorType::Rgba) => {
            let has_a = frame.color_type == png::ColorType::Rgba;
            let stride = if has_a { 4 } else { 3 };
            if used.len() < n * stride {
                return Ok(None);
            }
            let buf = transform_3ch_to_linear_p3_rgba16f(
                &*t,
                w,
                h,
                tw,
                th,
                has_a,
                |i| [
                    f32::from(used[i * stride]) / 255.0,
                    f32::from(used[i * stride + 1]) / 255.0,
                    f32::from(used[i * stride + 2]) / 255.0,
                ],
                |i| if has_a { f32::from(used[i * stride + 3]) / 255.0 } else { 1.0 },
            )?;
            (buf, 8, name)
        }
        (png::BitDepth::Eight, png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha) => {
            let has_a = frame.color_type == png::ColorType::GrayscaleAlpha;
            let stride = if has_a { 2 } else { 1 };
            if used.len() < n * stride {
                return Ok(None);
            }
            let buf = transform_3ch_to_linear_p3_rgba16f(
                &*t,
                w,
                h,
                tw,
                th,
                has_a,
                |i| {
                    let g = f32::from(used[i * stride]) / 255.0;
                    [g, g, g]
                },
                |i| if has_a { f32::from(used[i * stride + 1]) / 255.0 } else { 1.0 },
            )?;
            (buf, 8, name)
        }
        _ => return Ok(None),
    };

    drop(raw);
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let (rgba16f, ow, oh) =
        orient_interleaved(rgba16f, tw, th, 4, extract_exif_orientation(ImageFormat::Png, bytes));
    Ok(Some(finish_linear_p3_rgba16f(rgba16f, ow, oh, bit_depth, label)))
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
    let (w, h, has_alpha) = (img.width, img.height, img.has_alpha);
    let (tw, th) = fit_dimensions(w, h, target_edge);
    if (tw as usize).checked_mul(th as usize).and_then(|p| p.checked_mul(8)).is_none_or(|b| b > MAX_DECODE_ALLOC_BYTES) {
        return Ok(None);
    }
    let (t, name) = ColorCore::global()
        .build_rgb_to_linear_p3_f32(icc.as_deref())
        .map_err(MiaoError::DecodeFailed)?;
    let rgba16f = transform_3ch_to_linear_p3_rgba16f(
        &*t,
        w,
        h,
        tw,
        th,
        has_alpha,
        |i| [
            f32::from(img.rgba[i * 4]) / 255.0,
            f32::from(img.rgba[i * 4 + 1]) / 255.0,
            f32::from(img.rgba[i * 4 + 2]) / 255.0,
        ],
        |i| f32::from(img.rgba[i * 4 + 3]) / 255.0,
    )?;
    drop(img);
    let (rgba16f, ow, oh) = orient_interleaved(
        rgba16f,
        tw,
        th,
        4,
        extract_exif_orientation(ImageFormat::WebP, bytes),
    );
    Ok(Some(finish_linear_p3_rgba16f(rgba16f, ow, oh, 8, name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use half::f16;

    #[test]
    fn decode_png_track_b_supports_16bit_grayscale_and_grayscale_alpha() {
        // 1) 16-bit Grayscale
        let mut gray16_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut gray16_png, 2, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Sixteen);
            let mut w = enc.write_header().unwrap();
            let mut data = Vec::new();
            data.extend_from_slice(&0x8000u16.to_be_bytes());
            data.extend_from_slice(&0xFFFFu16.to_be_bytes());
            w.write_image_data(&data).unwrap();
        }
        let img = decode_png_track_b(&gray16_png, 2560, None)
            .expect("16-bit Grayscale PNG 轨 B 不应失败")
            .expect("16-bit Grayscale PNG 应命中轨 B 保留 16-bit 精度");
        assert_eq!((img.width, img.height, img.bit_depth), (2, 1, 16));
        let mid_r = f16::from_bits(img.rgba16f[0]).to_f32();
        let mid_g = f16::from_bits(img.rgba16f[1]).to_f32();
        let mid_b = f16::from_bits(img.rgba16f[2]).to_f32();
        let mid_a = f16::from_bits(img.rgba16f[3]).to_f32();
        assert!((mid_r - mid_g).abs() < 0.01 && (mid_g - mid_b).abs() < 0.01);
        assert!(mid_r > 0.15 && mid_r < 0.30, "中灰 sRGB 0.5 线性化应约 0.214，实际 {mid_r}");
        assert!((mid_a - 1.0).abs() < 0.01);

        // 2) 16-bit GrayscaleAlpha
        let mut ga16_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut ga16_png, 1, 1);
            enc.set_color(png::ColorType::GrayscaleAlpha);
            enc.set_depth(png::BitDepth::Sixteen);
            let mut w = enc.write_header().unwrap();
            let mut data = Vec::new();
            data.extend_from_slice(&0xFFFFu16.to_be_bytes());
            data.extend_from_slice(&0x8000u16.to_be_bytes());
            w.write_image_data(&data).unwrap();
        }
        let img_a = decode_png_track_b(&ga16_png, 2560, None)
            .expect("16-bit GrayscaleAlpha PNG 轨 B 不应失败")
            .expect("16-bit GrayscaleAlpha PNG 应命中轨 B");
        assert_eq!(img_a.bit_depth, 16);
        let white_r = f16::from_bits(img_a.rgba16f[0]).to_f32();
        let half_a = f16::from_bits(img_a.rgba16f[3]).to_f32();
        assert!((white_r - 1.0).abs() < 0.02);
        assert!((half_a - 0.5).abs() < 0.02);
    }

    #[test]
    fn decode_jpeg_track_b_rejects_progressive_bomb_header() {
        // SOI + SOF2 (0xFFC2, progressive, 12000×12000, 3 components) + EOI
        let mut bomb = vec![0xFF, 0xD8, 0xFF, 0xC2, 0x00, 0x11, 0x08];
        bomb.extend_from_slice(&12_000u16.to_be_bytes());
        bomb.extend_from_slice(&12_000u16.to_be_bytes());
        bomb.push(3);
        bomb.extend_from_slice(&[1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
        bomb.extend_from_slice(&[0xFF, 0xD9]);
        let err = decode_jpeg_track_b(&bomb, 2560, None)
            .expect_err("超大渐进式 JPEG 炸弹必须在解码前被拦截");
        assert!(matches!(err, MiaoError::DecodeFailed(_)));
    }
}
