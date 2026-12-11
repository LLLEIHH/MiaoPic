//! 超大图流式/大尺寸解码辅助（逐行流式 PNG 鸟瞰/切片、大图 JPEG/TIFF/WebP 原样读取与盒式降采样）。

use std::io::{BufRead, Cursor, Seek};
use std::sync::atomic::AtomicBool;

use tiff::decoder::{Decoder as TiffDecoder, DecodingResult, Limits as TiffLimits};
use tiff::tags::Tag;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::color_core;
use crate::error::{MiaoError, MiaoResult};

use super::decode::{extract_exif_orientation, DecodedImage};
use super::decode_color::{has_adobe_app14, resolve_jpeg_rgb_icc};
use super::format::ImageFormat;
use super::resize::fit_dimensions;
use super::router_hdr::check_cancelled_msg;
use super::tile_engine::{
    validate_tile_source_dims, MAX_TILE_SOURCE_DIM, SESSION_CACHE_MAX_BYTES,
};
use super::track_b::orient_interleaved;

const CANCEL_MSG: &str = "虚拟瓦片解码已取消";

/// 大图原始交错像素会话载荷：`(pixels, width, height, channels, icc)`。
pub(crate) type LargeRawImage = (Vec<u8>, u32, u32, usize, Option<Vec<u8>>);

#[inline]
fn div_round_u8(sum: u64, div: u64) -> u8 {
    sum.saturating_add(div / 2)
        .checked_div(div)
        .unwrap_or(0)
        .min(255) as u8
}

/// PNG 真正逐行流式鸟瞰降采样（`next_row()`），对 `1920×32000` PNG 仅占 ~2 MB 内存。
pub(crate) fn decode_png_overview_streaming<R: BufRead + Seek>(
    reader_in: R,
    max_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let mut decoder = png::Decoder::new(reader_in);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 鸟瞰读取头失败: {e}")))?;
    let (w, h) = (reader.info().width, reader.info().height);
    validate_tile_source_dims(w, h, "PNG 鸟瞰")?;
    let icc = reader.info().icc_profile.as_ref().map(|c| c.to_vec());
    let (tw, th) = fit_dimensions(w, h, max_edge);

    let (w_u, h_u, tw_u, th_u) = (w as usize, h as usize, tw as usize, th as usize);
    let mut acc = vec![[0u64; 5]; tw_u * th_u];
    let mut y = 0usize;
    let ct = reader.output_color_type().0;
    let has_alpha = matches!(ct, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha);

    while let Some(row) = reader
        .next_row()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 流式鸟瞰解码失败: {e}")))?
    {
        if y % 256 == 0 {
            check_cancelled_msg(cancel, CANCEL_MSG)?;
        }
        let dy = (y * th_u / h_u).min(th_u - 1);
        accumulate_png_row(ct, row.data(), w_u, tw_u, &mut acc[dy * tw_u..(dy + 1) * tw_u]);
        y += 1;
        if y >= h_u {
            break;
        }
    }

    let mut rgba = vec![0u8; tw_u * th_u * 4];
    for (dst, b) in rgba.chunks_exact_mut(4).zip(acc.iter()) {
        let cnt = b[4].max(1);
        if has_alpha {
            let a_sum = b[3];
            dst[0] = div_round_u8(b[0], a_sum);
            dst[1] = div_round_u8(b[1], a_sum);
            dst[2] = div_round_u8(b[2], a_sum);
            dst[3] = div_round_u8(a_sum, cnt);
        } else {
            dst[0] = div_round_u8(b[0], cnt);
            dst[1] = div_round_u8(b[1], cnt);
            dst[2] = div_round_u8(b[2], cnt);
            dst[3] = 255;
        }
    }
    Ok((DecodedImage::new_with_alpha(tw, th, rgba, has_alpha)?, w, h, icc))
}

#[inline]
fn add_bucket(b: &mut [u64; 5], r: u64, g: u64, bl: u64, a: u64) {
    b[0] += r;
    b[1] += g;
    b[2] += bl;
    b[3] += a;
    b[4] += 1;
}

fn accumulate_png_row(ct: png::ColorType, data: &[u8], w_u: usize, tw_u: usize, row_dst: &mut [[u64; 5]]) {
    match ct {
        png::ColorType::Rgba => {
            for (x, px) in data.chunks_exact(4).take(w_u).enumerate() {
                let a = u64::from(px[3]);
                add_bucket(&mut row_dst[(x * tw_u / w_u).min(tw_u - 1)], u64::from(px[0]) * a, u64::from(px[1]) * a, u64::from(px[2]) * a, a);
            }
        }
        png::ColorType::Rgb => {
            for (x, px) in data.chunks_exact(3).take(w_u).enumerate() {
                add_bucket(&mut row_dst[(x * tw_u / w_u).min(tw_u - 1)], u64::from(px[0]), u64::from(px[1]), u64::from(px[2]), 255);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (x, px) in data.chunks_exact(2).take(w_u).enumerate() {
                let (g, a) = (u64::from(px[0]), u64::from(px[1]));
                let ga = g * a;
                add_bucket(&mut row_dst[(x * tw_u / w_u).min(tw_u - 1)], ga, ga, ga, a);
            }
        }
        _ => {
            for (x, &gv) in data.iter().take(w_u).enumerate() {
                let g = u64::from(gv);
                add_bucket(&mut row_dst[(x * tw_u / w_u).min(tw_u - 1)], g, g, g, 255);
            }
        }
    }
}

/// 巨型 PNG 零全图内存逐行流式裁切单块瓦片（峰值内存仅单瓦片 `<= 16 MB`）。
pub(crate) fn decode_png_tile_streaming<R: BufRead + Seek>(
    reader_in: R,
    x0: u32,
    y0: u32,
    tw: u32,
    th: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let mut decoder = png::Decoder::new(reader_in);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 瓦片头失败: {e}")))?;
    let icc = reader.info().icc_profile.as_ref().map(|c| c.to_vec());
    let ct = reader.output_color_type().0;
    let has_alpha = matches!(ct, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha);
    let mut rgba = vec![0u8; (tw as usize) * (th as usize) * 4];
    let (y1, x0_u, tw_u) = (y0 + th, x0 as usize, tw as usize);
    let mut y = 0u32;

    while let Some(row) = reader
        .next_row()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 流式瓦片失败: {e}")))?
    {
        if y % 256 == 0 {
            check_cancelled_msg(cancel, CANCEL_MSG)?;
        }
        if y >= y1 {
            break;
        }
        if y >= y0 {
            let dst = &mut rgba[((y - y0) as usize) * tw_u * 4..((y - y0 + 1) as usize) * tw_u * 4];
            unpack_png_row_slice(ct, row.data(), x0_u, tw_u, dst);
        }
        y += 1;
    }
    Ok((DecodedImage::new_with_alpha(tw, th, rgba, has_alpha)?, icc))
}

/// 将预算内（`<= 256 MB`）的大图 PNG 解码装入单槽瓦片会话缓存（不透明图按 3B/px 省 25% 内存）。
pub(crate) fn decode_png_full_for_session<R: BufRead + Seek>(
    reader_in: R,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<LargeRawImage> {
    let mut decoder = png::Decoder::new(reader_in);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 会话头失败: {e}")))?;
    let (w, h) = (reader.info().width, reader.info().height);
    validate_tile_source_dims(w, h, "PNG 会话")?;
    let icc = reader.info().icc_profile.as_ref().map(|c| c.to_vec());
    let ct = reader.output_color_type().0;
    let ch = if matches!(ct, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha) { 4 } else { 3 };
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * ch];
    let mut y = 0usize;

    while let Some(row) = reader
        .next_row()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 会话解码失败: {e}")))?
    {
        if y % 256 == 0 {
            check_cancelled_msg(cancel, CANCEL_MSG)?;
        }
        let data = row.data();
        let dst = &mut pixels[y * (w as usize) * ch..(y + 1) * (w as usize) * ch];
        match (ct, ch) {
            (png::ColorType::Rgba, 4) | (png::ColorType::Rgb, 3) => {
                let copy_len = dst.len().min(data.len());
                dst[..copy_len].copy_from_slice(&data[..copy_len]);
            }
            (png::ColorType::GrayscaleAlpha, 4) => {
                for (d, s) in dst.chunks_exact_mut(4).zip(data.chunks_exact(2)) {
                    d.copy_from_slice(&[s[0], s[0], s[0], s[1]]);
                }
            }
            _ => {
                for (d, &g) in dst.chunks_exact_mut(3).zip(data.iter()) {
                    d.copy_from_slice(&[g, g, g]);
                }
            }
        }
        y += 1;
        if y >= h as usize {
            break;
        }
    }
    Ok((pixels, w, h, ch, icc))
}

fn unpack_png_row_slice(ct: png::ColorType, data: &[u8], x0: usize, tw: usize, dst: &mut [u8]) {
    match ct {
        png::ColorType::Rgba => {
            let start = x0 * 4;
            let end = (start + tw * 4).min(data.len());
            if start < end {
                dst[..end - start].copy_from_slice(&data[start..end]);
            }
        }
        png::ColorType::Rgb => {
            for (d, s) in dst.chunks_exact_mut(4).zip(data.chunks_exact(3).skip(x0)).take(tw) {
                d.copy_from_slice(&[s[0], s[1], s[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (d, s) in dst.chunks_exact_mut(4).zip(data.chunks_exact(2).skip(x0)).take(tw) {
                d.copy_from_slice(&[s[0], s[0], s[0], s[1]]);
            }
        }
        _ => {
            for (d, &g) in dst.chunks_exact_mut(4).zip(data.iter().skip(x0)).take(tw) {
                d.copy_from_slice(&[g, g, g, 255]);
            }
        }
    }
}

pub(crate) fn decode_jpeg_large_raw(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> MiaoResult<LargeRawImage> {
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(MAX_TILE_SOURCE_DIM as usize)
        .set_max_height(MAX_TILE_SOURCE_DIM as usize);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers()
        .map_err(|e| MiaoError::DecodeFailed(format!("大图 JPEG 头部失败: {e:?}")))?;
    let info = dec.info().ok_or_else(|| MiaoError::DecodeFailed("大图 JPEG 缺少尺寸".into()))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let px = validate_tile_source_dims(w, h, "大图 JPEG")? as usize;
    check_cancelled_msg(cancel, CANCEL_MSG)?;

    let icc = resolve_jpeg_rgb_icc(bytes, dec.icc_profile());
    let (pixels, ch, final_icc) = match dec.input_colorspace() {
        Some(cs @ (ColorSpace::CMYK | ColorSpace::YCCK)) => {
            let is_ycck = matches!(cs, ColorSpace::YCCK);
            let c_opts = DecoderOptions::default()
                .jpeg_set_out_colorspace(cs)
                .set_max_width(MAX_TILE_SOURCE_DIM as usize)
                .set_max_height(MAX_TILE_SOURCE_DIM as usize);
            let mut raw = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), c_opts)
                .decode()
                .map_err(|e| MiaoError::DecodeFailed(format!("大图 CMYK JPEG 失败: {e:?}")))?;
            raw.truncate(px * 4);
            if is_ycck {
                for p in raw.chunks_exact_mut(4) {
                    let (y, cb, cr) = (f32::from(p[0]), f32::from(p[1]) - 128.0, f32::from(p[2]) - 128.0);
                    p[0] = (y + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
                    p[1] = (y - 0.344_136 * cb - 0.714_136 * cr).round().clamp(0.0, 255.0) as u8;
                    p[2] = (y + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
                    p[3] = !p[3];
                }
            } else if has_adobe_app14(bytes) {
                for b in &mut raw {
                    *b = !*b;
                }
            }
            let rgba = color_core::convert_cmyk8_to_srgb8(&raw, None, icc.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            (rgba, 4, None)
        }
        _ => {
            let mut rgb = dec
                .decode()
                .map_err(|e| MiaoError::DecodeFailed(format!("大图 JPEG 解码失败: {e:?}")))?;
            if rgb.len() < px * 3 {
                return Err(MiaoError::DecodeFailed("大图 JPEG 像素缓冲不足".into()));
            }
            rgb.truncate(px * 3);
            (rgb, 3, icc)
        }
    };
    let orient = extract_exif_orientation(ImageFormat::Jpeg, bytes);
    let (pixels, ow, oh) = orient_interleaved(pixels, w, h, ch, orient);
    Ok((pixels, ow, oh, ch, final_icc))
}

pub(crate) fn decode_tiff_large_raw(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> MiaoResult<LargeRawImage> {
    let mut limits = TiffLimits::default();
    limits.decoding_buffer_size = SESSION_CACHE_MAX_BYTES * 2;
    limits.intermediate_buffer_size = SESSION_CACHE_MAX_BYTES * 2;
    let mut dec = TiffDecoder::new(Cursor::new(bytes))
        .map(|d| d.with_limits(limits))
        .map_err(|e| MiaoError::DecodeFailed(format!("大图 TIFF 头部失败: {e}")))?;
    let (w, h) = dec.dimensions().map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;
    let px = validate_tile_source_dims(w, h, "大图 TIFF")? as usize;
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let icc = dec
        .find_tag_unsigned_vec::<u8>(Tag::Unknown(34675))
        .ok()
        .flatten()
        .filter(|v| !v.is_empty());
    let res = dec
        .read_image()
        .map_err(|e| MiaoError::DecodeFailed(format!("大图 TIFF 解码失败: {e}")))?;
    let (pixels, ch) = match res {
        DecodingResult::U8(raw) if raw.len() >= px * 4 => (raw[..px * 4].to_vec(), 4),
        DecodingResult::U8(raw) if raw.len() >= px * 3 => (raw[..px * 3].to_vec(), 3),
        _ => return Err(MiaoError::DecodeFailed("大图 TIFF 暂不支持该样本格式".into())),
    };
    Ok((pixels, w, h, ch, icc))
}

pub(crate) fn decode_webp_large_raw(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> MiaoResult<LargeRawImage> {
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let icc = color_core::extract_webp_icc(bytes);
    let wimg = webp::Decoder::new(bytes)
        .decode()
        .ok_or_else(|| MiaoError::DecodeFailed("大图 WebP 解码失败".into()))?;
    let (w, h) = (wimg.width(), wimg.height());
    let px = validate_tile_source_dims(w, h, "大图 WebP")? as usize;
    let raw = &*wimg;
    if raw.len() >= px * 4 {
        Ok((raw[..px * 4].to_vec(), w, h, 4, icc))
    } else if raw.len() >= px * 3 {
        Ok((raw[..px * 3].to_vec(), w, h, 3, icc))
    } else {
        Err(MiaoError::DecodeFailed("大图 WebP 像素缓冲不足".into()))
    }
}

pub(crate) fn box_downsample_interleaved(
    src: &[u8],
    w: u32,
    h: u32,
    ch: usize,
    max_edge: u32,
) -> MiaoResult<DecodedImage> {
    let (tw, th) = fit_dimensions(w, h, max_edge);
    let (w_u, h_u, tw_u, th_u) = (w as usize, h as usize, tw as usize, th as usize);
    let mut rgba = vec![0u8; tw_u * th_u * 4];
    for dy in 0..th_u {
        let (y0, y1) = (dy * h_u / th_u, ((dy + 1) * h_u / th_u).max(dy * h_u / th_u + 1).min(h_u));
        for dx in 0..tw_u {
            let (x0, x1) = (dx * w_u / tw_u, ((dx + 1) * w_u / tw_u).max(dx * w_u / tw_u + 1).min(w_u));
            let (mut r, mut g, mut b, mut a, mut cnt) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in y0..y1 {
                let row = sy * w_u * ch;
                for sx in x0..x1 {
                    let o = row + sx * ch;
                    r += u64::from(src[o]);
                    g += u64::from(src[o + 1]);
                    b += u64::from(src[o + 2]);
                    a += if ch == 4 { u64::from(src[o + 3]) } else { 255 };
                    cnt += 1;
                }
            }
            let c = cnt.max(1);
            let dst = (dy * tw_u + dx) * 4;
            rgba[dst..dst + 4].copy_from_slice(&[
                div_round_u8(r, c),
                div_round_u8(g, c),
                div_round_u8(b, c),
                div_round_u8(a, c),
            ]);
        }
    }
    DecodedImage::new_with_alpha(tw, th, rgba, ch == 4)
}
