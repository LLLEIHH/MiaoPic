//! 轨 B 高保真广色域解码（Straight Alpha → `moxcms` → `Linear Display P3 f32` → 线性光 SIMD 缩放 → `RGBA16F`）。
//!
//! 覆盖 Display P3 / Adobe RGB / BT.2020 / ProPhoto / CMYK / 16-bit 源图（PSD / TIFF / JPEG / PNG / WebP），
//! 避免精看审稿前过早压死到 8-bit sRGB，同时确保原生 8-bit sRGB 返回 `Ok(None)` 走轻量路径。

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use moxcms::TransformExecutor;
use rayon::prelude::*;

use crate::color_core::ColorCore;
use crate::error::{MiaoError, MiaoResult};

use super::decode::{validate_decode_dims, MAX_DECODE_ALLOC_BYTES};
pub(super) use super::decode::orient_interleaved;
use super::format::ImageFormat;
use super::hdr::math::write_f16_rgba;
use super::hdr::{
    resize_linear_f32_strips_to_rgba16f, HdrKind, HdrLinearImage, LinearColorSpace,
};
use super::psd::{self, PsdMode};
use super::resize::fit_dimensions;
use super::router_hdr::check_cancelled_msg;
use super::track_b_raster::{
    decode_jpeg_track_b, decode_png_track_b, decode_tiff_track_b, decode_webp_track_b,
};

const PAR_PIXEL_THRESHOLD: usize = 65_536;
const CHUNK_PX: usize = 16_384;
pub(super) const CANCEL_MSG: &str = "轨 B 广色域预览解码已取消";

/// 尝试将广色域 SDR / CMYK / 16-bit 素材直接解码到 `Linear Display P3 RGBA16F`。
///
/// 返回 `Ok(None)` 表示该素材为普通 8-bit sRGB（或交由常规路径处理）。
pub fn try_decode_wide_sdr_linear_p3(
    fmt: ImageFormat,
    source: &Path,
    bytes: Option<&[u8]>,
    target_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<Option<HdrLinearImage>> {
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    match fmt {
        ImageFormat::PsdRgb8 => decode_psd_track_b(source, target_edge, cancel),
        ImageFormat::Tiff => bytes.map_or(Ok(None), |b| decode_tiff_track_b(b, target_edge, cancel)),
        ImageFormat::Jpeg => bytes.map_or(Ok(None), |b| decode_jpeg_track_b(b, target_edge, cancel)),
        ImageFormat::Png => bytes.map_or(Ok(None), |b| decode_png_track_b(b, target_edge, cancel)),
        ImageFormat::WebP => bytes.map_or(Ok(None), |b| decode_webp_track_b(b, target_edge, cancel)),
        _ => Ok(None),
    }
}

pub(super) fn is_non_srgb_icc(icc: Option<&[u8]>) -> bool {
    icc.is_some_and(|b| !b.is_empty() && !ColorCore::is_identity_srgb_icc(b))
}

fn decode_psd_track_b(
    source: &Path,
    target_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<Option<HdrLinearImage>> {
    let file = File::open(source)?;
    if file.metadata()?.len() == 0 {
        return Ok(None);
    }
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let meta = psd::header::scan(&mut reader)?;
    let has_wide_icc = meta.mode == PsdMode::Rgb && is_non_srgb_icc(meta.embedded_icc.as_deref());
    let needs_track_b = meta.mode == PsdMode::Cmyk || meta.depth == 16 || has_wide_icc;
    if !needs_track_b || meta.compression > 3 || meta.depth == 32 || meta.is_unmerged_placeholder() {
        return Ok(None);
    }
    check_cancelled_msg(cancel, CANCEL_MSG)?;

    let _n = validate_decode_dims(meta.width, meta.height, "PSD 轨 B")?;
    let (tw, th) = fit_dimensions(meta.width, meta.height, target_edge);
    let out_f16_bytes = (tw as usize)
        .checked_mul(th as usize)
        .and_then(|px| px.checked_mul(std::mem::size_of::<u16>() * 4))
        .ok_or_else(|| MiaoError::DecodeFailed("PSD 轨 B 输出缓冲溢出".into()))?;
    if out_f16_bytes > MAX_DECODE_ALLOC_BYTES {
        return Ok(None);
    }
    let Some(planes) = psd::read_planes_streaming(&mut reader, &meta, MAX_DECODE_ALLOC_BYTES)? else {
        return Ok(None);
    };
    check_cancelled_msg(cancel, CANCEL_MSG)?;

    let core = ColorCore::global();
    let rd16 = |p: &[u8], i: usize| u16::from_be_bytes([p[i * 2], p[i * 2 + 1]]);
    let (rgba16f, label) = match (meta.mode, meta.depth) {
        (PsdMode::Cmyk, 8) => {
            let t = core.resolve_cmyk_to_linear_p3_f32(meta.embedded_icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
            let buf = transform_4ch_to_linear_p3_rgba16f(
                &*t,
                meta.width,
                meta.height,
                tw,
                th,
                meta.has_alpha,
                |i| [
                    f32::from(!planes[0][i]) / 255.0,
                    f32::from(!planes[1][i]) / 255.0,
                    f32::from(!planes[2][i]) / 255.0,
                    f32::from(!planes[3][i]) / 255.0,
                ],
                |i| if meta.has_alpha { f32::from(planes[4][i]) / 255.0 } else { 1.0 },
            )?;
            (buf, cmyk_profile_label(meta.embedded_icc.as_deref(), 8))
        }
        (PsdMode::Cmyk, 16) => {
            let t = core.resolve_cmyk_to_linear_p3_f32(meta.embedded_icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
            let buf = transform_4ch_to_linear_p3_rgba16f(
                &*t,
                meta.width,
                meta.height,
                tw,
                th,
                meta.has_alpha,
                |i| [
                    f32::from(!rd16(&planes[0], i)) / 65535.0,
                    f32::from(!rd16(&planes[1], i)) / 65535.0,
                    f32::from(!rd16(&planes[2], i)) / 65535.0,
                    f32::from(!rd16(&planes[3], i)) / 65535.0,
                ],
                |i| if meta.has_alpha { f32::from(rd16(&planes[4], i)) / 65535.0 } else { 1.0 },
            )?;
            (buf, cmyk_profile_label(meta.embedded_icc.as_deref(), 16))
        }
        (PsdMode::Rgb, 16) => {
            let (t, name) = core.build_rgb_to_linear_p3_f32(meta.embedded_icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
            let buf = transform_3ch_to_linear_p3_rgba16f(
                &*t,
                meta.width,
                meta.height,
                tw,
                th,
                meta.has_alpha,
                |i| [
                    f32::from(rd16(&planes[0], i)) / 65535.0,
                    f32::from(rd16(&planes[1], i)) / 65535.0,
                    f32::from(rd16(&planes[2], i)) / 65535.0,
                ],
                |i| if meta.has_alpha { f32::from(rd16(&planes[3], i)) / 65535.0 } else { 1.0 },
            )?;
            (buf, format!("{name} (16-bit)"))
        }
        (PsdMode::Rgb, 8) => {
            let (t, name) = core.build_rgb_to_linear_p3_f32(meta.embedded_icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
            let buf = transform_3ch_to_linear_p3_rgba16f(
                &*t,
                meta.width,
                meta.height,
                tw,
                th,
                meta.has_alpha,
                |i| [
                    f32::from(planes[0][i]) / 255.0,
                    f32::from(planes[1][i]) / 255.0,
                    f32::from(planes[2][i]) / 255.0,
                ],
                |i| if meta.has_alpha { f32::from(planes[3][i]) / 255.0 } else { 1.0 },
            )?;
            (buf, name)
        }
        _ => return Ok(None),
    };
    drop(planes);

    check_cancelled_msg(cancel, CANCEL_MSG)?;
    Ok(Some(finish_linear_p3_rgba16f(
        rgba16f,
        tw,
        th,
        meta.depth as u8,
        label,
    )))
}

pub(super) fn cmyk_profile_label(embedded: Option<&[u8]>, bit_depth: u8) -> String {
    let name = embedded
        .and_then(super::hdr::extract_icc_description_ascii)
        .unwrap_or_else(|| ColorCore::global().active_cmyk_summary().0);
    if bit_depth >= 16 {
        format!("CMYK {bit_depth}-bit ({name})")
    } else {
        format!("CMYK ({name})")
    }
}

/// 条带流式 `3ch RGB → Linear Display P3 RGBA16F`：
/// - 需要缩放时直接通过 `resize_linear_f32_strips_to_rgba16f` 按 `<= 4 MiB` 条带边转换边预乘 Lanczos3 缩放直出 `RGBA16F`；
/// - 无需缩放时按块直出 `RGBA16F`，彻底消除 512 MiB–1 GiB 全尺寸 `Vec<f32>` 峰值分配。
#[allow(clippy::too_many_arguments)]
pub(super) fn transform_3ch_to_linear_p3_rgba16f(
    transform: &(dyn TransformExecutor<f32> + Send + Sync),
    w: u32,
    h: u32,
    tw: u32,
    th: u32,
    has_alpha: bool,
    read_rgb: impl Fn(usize) -> [f32; 3] + Sync,
    read_alpha: impl Fn(usize) -> f32 + Sync,
) -> MiaoResult<Vec<u16>> {
    let (w_u, h_u) = (w as usize, h as usize);
    let n = w_u
        .checked_mul(h_u)
        .ok_or_else(|| MiaoError::DecodeFailed("轨 B RGB 像素计数溢出".into()))?;
    if tw != w || th != h {
        let had_err = AtomicBool::new(false);
        let out = resize_linear_f32_strips_to_rgba16f(w, h, tw, th, has_alpha, |y, dst_row| {
            let row_start = y * w_u;
            let mut src_buf = Vec::with_capacity(w_u * 3);
            for x in 0..w_u {
                src_buf.extend_from_slice(&read_rgb(row_start + x));
            }
            let mut rgb_buf = vec![0.0f32; w_u * 3];
            if transform.transform(&src_buf, &mut rgb_buf).is_err() {
                had_err.store(true, Ordering::Relaxed);
                return;
            }
            for (x, (px, rgb)) in dst_row.chunks_exact_mut(4).zip(rgb_buf.chunks_exact(3)).enumerate() {
                if has_alpha {
                    let a = read_alpha(row_start + x).clamp(0.0, 1.0);
                    px[0] = rgb[0] * a;
                    px[1] = rgb[1] * a;
                    px[2] = rgb[2] * a;
                    px[3] = a;
                } else {
                    px[0] = rgb[0];
                    px[1] = rgb[1];
                    px[2] = rgb[2];
                    px[3] = 1.0;
                }
            }
        })?;
        if had_err.load(Ordering::Relaxed) {
            return Err(MiaoError::DecodeFailed("轨 B RGB→Linear P3 条带变换失败".into()));
        }
        return Ok(out);
    }

    let out_bytes = n
        .checked_mul(std::mem::size_of::<u16>() * 4)
        .ok_or_else(|| MiaoError::DecodeFailed("轨 B RGB RGBA16F 缓冲长度溢出".into()))?;
    if out_bytes > MAX_DECODE_ALLOC_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "轨 B RGB RGBA16F 缓冲超限：{out_bytes} > {MAX_DECODE_ALLOC_BYTES}"
        )));
    }
    let mut out = vec![0u16; n * 4];
    let run = |start: usize, dst: &mut [u16], src_buf: &mut Vec<f32>, rgb_buf: &mut Vec<f32>| -> MiaoResult<()> {
        let cnt = dst.len() / 4;
        src_buf.clear();
        src_buf.reserve(cnt * 3);
        for i in 0..cnt {
            src_buf.extend_from_slice(&read_rgb(start + i));
        }
        rgb_buf.resize(cnt * 3, 0.0);
        transform
            .transform(src_buf, rgb_buf)
            .map_err(|e| MiaoError::DecodeFailed(format!("轨 B RGB→Linear P3 变换失败: {e:?}")))?;
        for (i, (px, rgb)) in dst.chunks_exact_mut(4).zip(rgb_buf.chunks_exact(3)).enumerate() {
            let a = if has_alpha { read_alpha(start + i) } else { 1.0 };
            write_f16_rgba(px, [rgb[0], rgb[1], rgb[2]], a);
        }
        Ok(())
    };
    if n >= PAR_PIXEL_THRESHOLD {
        out.par_chunks_mut(CHUNK_PX * 4).enumerate().try_for_each_init(
            || (Vec::with_capacity(CHUNK_PX * 3), Vec::with_capacity(CHUNK_PX * 3)),
            |(s, d), (ci, chunk)| run(ci * CHUNK_PX, chunk, s, d),
        )?;
    } else {
        let (mut s, mut d) = (Vec::with_capacity(n * 3), Vec::with_capacity(n * 3));
        run(0, &mut out, &mut s, &mut d)?;
    }
    Ok(out)
}

/// 条带流式 `4ch CMYK → Linear Display P3 RGBA16F`（消除全尺寸 `Vec<f32>` 峰值分配）。
#[allow(clippy::too_many_arguments)]
pub(super) fn transform_4ch_to_linear_p3_rgba16f(
    transform: &(dyn TransformExecutor<f32> + Send + Sync),
    w: u32,
    h: u32,
    tw: u32,
    th: u32,
    has_alpha: bool,
    read_cmyk: impl Fn(usize) -> [f32; 4] + Sync,
    read_alpha: impl Fn(usize) -> f32 + Sync,
) -> MiaoResult<Vec<u16>> {
    let (w_u, h_u) = (w as usize, h as usize);
    let n = w_u
        .checked_mul(h_u)
        .ok_or_else(|| MiaoError::DecodeFailed("轨 B CMYK 像素计数溢出".into()))?;
    if tw != w || th != h {
        let had_err = AtomicBool::new(false);
        let out = resize_linear_f32_strips_to_rgba16f(w, h, tw, th, has_alpha, |y, dst_row| {
            let row_start = y * w_u;
            let mut src_buf = Vec::with_capacity(w_u * 4);
            for x in 0..w_u {
                src_buf.extend_from_slice(&read_cmyk(row_start + x));
            }
            let mut rgb_buf = vec![0.0f32; w_u * 3];
            if transform.transform(&src_buf, &mut rgb_buf).is_err() {
                had_err.store(true, Ordering::Relaxed);
                return;
            }
            for (x, (px, rgb)) in dst_row.chunks_exact_mut(4).zip(rgb_buf.chunks_exact(3)).enumerate() {
                if has_alpha {
                    let a = read_alpha(row_start + x).clamp(0.0, 1.0);
                    px[0] = rgb[0] * a;
                    px[1] = rgb[1] * a;
                    px[2] = rgb[2] * a;
                    px[3] = a;
                } else {
                    px[0] = rgb[0];
                    px[1] = rgb[1];
                    px[2] = rgb[2];
                    px[3] = 1.0;
                }
            }
        })?;
        if had_err.load(Ordering::Relaxed) {
            return Err(MiaoError::DecodeFailed("轨 B CMYK→Linear P3 条带变换失败".into()));
        }
        return Ok(out);
    }

    let out_bytes = n
        .checked_mul(std::mem::size_of::<u16>() * 4)
        .ok_or_else(|| MiaoError::DecodeFailed("轨 B CMYK RGBA16F 缓冲长度溢出".into()))?;
    if out_bytes > MAX_DECODE_ALLOC_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "轨 B CMYK RGBA16F 缓冲超限：{out_bytes} > {MAX_DECODE_ALLOC_BYTES}"
        )));
    }
    let mut out = vec![0u16; n * 4];
    let run = |start: usize, dst: &mut [u16], src_buf: &mut Vec<f32>, rgb_buf: &mut Vec<f32>| -> MiaoResult<()> {
        let cnt = dst.len() / 4;
        src_buf.clear();
        src_buf.reserve(cnt * 4);
        for i in 0..cnt {
            src_buf.extend_from_slice(&read_cmyk(start + i));
        }
        rgb_buf.resize(cnt * 3, 0.0);
        transform
            .transform(src_buf, rgb_buf)
            .map_err(|e| MiaoError::DecodeFailed(format!("轨 B CMYK→Linear P3 变换失败: {e:?}")))?;
        for (i, (px, rgb)) in dst.chunks_exact_mut(4).zip(rgb_buf.chunks_exact(3)).enumerate() {
            let a = if has_alpha { read_alpha(start + i) } else { 1.0 };
            write_f16_rgba(px, [rgb[0], rgb[1], rgb[2]], a);
        }
        Ok(())
    };
    if n >= PAR_PIXEL_THRESHOLD {
        out.par_chunks_mut(CHUNK_PX * 4).enumerate().try_for_each_init(
            || (Vec::with_capacity(CHUNK_PX * 4), Vec::with_capacity(CHUNK_PX * 3)),
            |(s, d), (ci, chunk)| run(ci * CHUNK_PX, chunk, s, d),
        )?;
    } else {
        let (mut s, mut d) = (Vec::with_capacity(n * 4), Vec::with_capacity(n * 3));
        run(0, &mut out, &mut s, &mut d)?;
    }
    Ok(out)
}

pub(super) fn finish_linear_p3_rgba16f(
    rgba16f: Vec<u16>,
    width: u32,
    height: u32,
    bit_depth: u8,
    profile_label: String,
) -> HdrLinearImage {
    HdrLinearImage {
        width,
        height,
        kind: HdrKind::None,
        color_space: LinearColorSpace::LinearDisplayP3,
        rgba16f,
        bit_depth,
        max_nits: 203.0,
        profile_label,
    }
}
