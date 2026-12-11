//! 轨 B 高保真广色域解码（Straight Alpha → `moxcms` → `Linear Display P3 f32` → 线性光 SIMD 缩放 → `RGBA16F`）。
//!
//! 覆盖 Display P3 / Adobe RGB / BT.2020 / ProPhoto / CMYK / 16-bit 源图（PSD / TIFF / JPEG / PNG / WebP），
//! 避免精看审稿前过早压死到 8-bit sRGB，同时确保原生 8-bit sRGB 返回 `Ok(None)` 走轻量路径。

use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use moxcms::TransformExecutor;
use rayon::prelude::*;

use crate::color_core::ColorCore;
use crate::error::{MiaoError, MiaoResult};

use super::decode::MAX_DECODE_ALLOC_BYTES;
use super::format::ImageFormat;
use super::hdr::math::pack_rgba16f;
use super::hdr::{HdrKind, HdrLinearImage, LinearColorSpace};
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

    let (w, h, bps, needed) = (
        meta.width as usize,
        meta.height as usize,
        meta.bytes_per_sample(),
        meta.needed_channels(),
    );
    let plane_bytes = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(bps))
        .and_then(|n| n.checked_mul(needed))
        .ok_or_else(|| MiaoError::DecodeFailed("PSD 轨 B 平面缓冲溢出".into()))?;
    if plane_bytes > MAX_DECODE_ALLOC_BYTES {
        return Ok(None);
    }

    reader
        .seek(SeekFrom::Start(meta.image_data_offset))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD seek 失败: {e}")))?;
    let planes = psd::rle::decode_planes_with_psb(
        &mut reader,
        w,
        h,
        meta.channels,
        needed,
        bps,
        meta.compression,
        meta.is_psb,
    )?;
    check_cancelled_msg(cancel, CANCEL_MSG)?;

    let n = w * h;
    let core = ColorCore::global();
    let rd16 = |p: &[u8], i: usize| u16::from_be_bytes([p[i * 2], p[i * 2 + 1]]);
    let (rgba_f32, label) = match (meta.mode, meta.depth) {
        (PsdMode::Cmyk, 8) => {
            let t = core.resolve_cmyk_to_linear_p3_f32(meta.embedded_icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
            let rgba = transform_4ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(!planes[0][i]) / 255.0,
                    f32::from(!planes[1][i]) / 255.0,
                    f32::from(!planes[2][i]) / 255.0,
                    f32::from(!planes[3][i]) / 255.0,
                ],
                |i| if meta.has_alpha { f32::from(planes[4][i]) / 255.0 } else { 1.0 },
            );
            (rgba, cmyk_profile_label(meta.embedded_icc.as_deref(), 8))
        }
        (PsdMode::Cmyk, 16) => {
            let t = core.resolve_cmyk_to_linear_p3_f32(meta.embedded_icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
            let rgba = transform_4ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(!rd16(&planes[0], i)) / 65535.0,
                    f32::from(!rd16(&planes[1], i)) / 65535.0,
                    f32::from(!rd16(&planes[2], i)) / 65535.0,
                    f32::from(!rd16(&planes[3], i)) / 65535.0,
                ],
                |i| if meta.has_alpha { f32::from(rd16(&planes[4], i)) / 65535.0 } else { 1.0 },
            );
            (rgba, cmyk_profile_label(meta.embedded_icc.as_deref(), 16))
        }
        (PsdMode::Rgb, 16) => {
            let (t, name) = core.build_rgb_to_linear_p3_f32(meta.embedded_icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
            let rgba = transform_3ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(rd16(&planes[0], i)) / 65535.0,
                    f32::from(rd16(&planes[1], i)) / 65535.0,
                    f32::from(rd16(&planes[2], i)) / 65535.0,
                ],
                |i| if meta.has_alpha { f32::from(rd16(&planes[3], i)) / 65535.0 } else { 1.0 },
            );
            (rgba, format!("{name} (16-bit)"))
        }
        (PsdMode::Rgb, 8) => {
            let (t, name) = core.build_rgb_to_linear_p3_f32(meta.embedded_icc.as_deref()).map_err(MiaoError::DecodeFailed)?;
            let rgba = transform_3ch_to_linear_p3(
                &*t,
                n,
                |i| [
                    f32::from(planes[0][i]) / 255.0,
                    f32::from(planes[1][i]) / 255.0,
                    f32::from(planes[2][i]) / 255.0,
                ],
                |i| if meta.has_alpha { f32::from(planes[3][i]) / 255.0 } else { 1.0 },
            );
            (rgba, name)
        }
        _ => return Ok(None),
    };

    check_cancelled_msg(cancel, CANCEL_MSG)?;
    finish_linear_p3(rgba_f32, meta.width, meta.height, meta.has_alpha, meta.depth as u8, label, target_edge)
        .map(Some)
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

pub(super) fn transform_3ch_to_linear_p3(
    transform: &(dyn TransformExecutor<f32> + Send + Sync),
    n: usize,
    read_rgb: impl Fn(usize) -> [f32; 3] + Sync,
    read_alpha: impl Fn(usize) -> f32 + Sync,
) -> Vec<f32> {
    let mut out = vec![0.0f32; n * 4];
    let run = |start: usize, dst: &mut [f32], src_buf: &mut Vec<f32>, rgb_buf: &mut Vec<f32>| {
        let cnt = dst.len() / 4;
        src_buf.clear();
        src_buf.reserve(cnt * 3);
        for i in 0..cnt {
            src_buf.extend_from_slice(&read_rgb(start + i));
        }
        rgb_buf.resize(cnt * 3, 0.0);
        if transform.transform(src_buf, rgb_buf).is_ok() {
            for (i, (px, rgb)) in dst.chunks_exact_mut(4).zip(rgb_buf.chunks_exact(3)).enumerate() {
                px[0] = rgb[0];
                px[1] = rgb[1];
                px[2] = rgb[2];
                px[3] = read_alpha(start + i);
            }
        }
    };
    if n >= PAR_PIXEL_THRESHOLD {
        out.par_chunks_mut(CHUNK_PX * 4).enumerate().for_each_init(
            || (Vec::with_capacity(CHUNK_PX * 3), Vec::with_capacity(CHUNK_PX * 3)),
            |(s, d), (ci, chunk)| run(ci * CHUNK_PX, chunk, s, d),
        );
    } else {
        let (mut s, mut d) = (Vec::with_capacity(n * 3), Vec::with_capacity(n * 3));
        run(0, &mut out, &mut s, &mut d);
    }
    out
}

pub(super) fn transform_4ch_to_linear_p3(
    transform: &(dyn TransformExecutor<f32> + Send + Sync),
    n: usize,
    read_cmyk: impl Fn(usize) -> [f32; 4] + Sync,
    read_alpha: impl Fn(usize) -> f32 + Sync,
) -> Vec<f32> {
    let mut out = vec![0.0f32; n * 4];
    let run = |start: usize, dst: &mut [f32], src_buf: &mut Vec<f32>, rgb_buf: &mut Vec<f32>| {
        let cnt = dst.len() / 4;
        src_buf.clear();
        src_buf.reserve(cnt * 4);
        for i in 0..cnt {
            src_buf.extend_from_slice(&read_cmyk(start + i));
        }
        rgb_buf.resize(cnt * 3, 0.0);
        if transform.transform(src_buf, rgb_buf).is_ok() {
            for (i, (px, rgb)) in dst.chunks_exact_mut(4).zip(rgb_buf.chunks_exact(3)).enumerate() {
                px[0] = rgb[0];
                px[1] = rgb[1];
                px[2] = rgb[2];
                px[3] = read_alpha(start + i);
            }
        }
    };
    if n >= PAR_PIXEL_THRESHOLD {
        out.par_chunks_mut(CHUNK_PX * 4).enumerate().for_each_init(
            || (Vec::with_capacity(CHUNK_PX * 4), Vec::with_capacity(CHUNK_PX * 3)),
            |(s, d), (ci, chunk)| run(ci * CHUNK_PX, chunk, s, d),
        );
    } else {
        let (mut s, mut d) = (Vec::with_capacity(n * 4), Vec::with_capacity(n * 3));
        run(0, &mut out, &mut s, &mut d);
    }
    out
}

/// 轨 B 线性光缩放与 `RGBA16F` 打包（带透明通道时严格执行 预乘 → SIMD `F32x4` 线性光缩放 → 反预乘）。
pub(super) fn finish_linear_p3(
    mut rgba_f32: Vec<f32>,
    w: u32,
    h: u32,
    has_alpha: bool,
    bit_depth: u8,
    profile_label: String,
    target_edge: u32,
) -> MiaoResult<HdrLinearImage> {
    let (tw, th) = fit_dimensions(w, h, target_edge);
    let final_f32 = if tw == w && th == h {
        rgba_f32
    } else {
        if has_alpha {
            for px in rgba_f32.chunks_exact_mut(4) {
                let a = px[3].clamp(0.0, 1.0);
                px[0] *= a;
                px[1] *= a;
                px[2] *= a;
            }
        }
        // SAFETY: `rgba_f32` 为 `Vec<f32>`，4 字节对齐，长度恰好为 `w * h * 4 * sizeof(f32)`，与 `PixelType::F32x4` 严格匹配。
        let src_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(rgba_f32.as_ptr().cast::<u8>(), rgba_f32.len() * 4)
        };
        let src_img = ImageRef::new(w, h, src_bytes, PixelType::F32x4)
            .map_err(|e| MiaoError::DecodeFailed(format!("轨 B 线性源图封装失败: {e}")))?;
        let mut dst_img = Image::new(tw, th, PixelType::F32x4);
        let mut resizer = Resizer::new();
        let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
        resizer
            .resize(&src_img, &mut dst_img, &opts)
            .map_err(|e| MiaoError::DecodeFailed(format!("轨 B 线性缩放失败: {e}")))?;
        let dst_bytes = dst_img.into_vec();
        let mut out_f32: Vec<f32> = dst_bytes
            .chunks_exact(4)
            .map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        if has_alpha {
            for px in out_f32.chunks_exact_mut(4) {
                let a = px[3].clamp(0.0, 1.0);
                if a > 1e-5 {
                    let inv = 1.0 / a;
                    px[0] *= inv;
                    px[1] *= inv;
                    px[2] *= inv;
                } else {
                    px[0] = 0.0;
                    px[1] = 0.0;
                    px[2] = 0.0;
                }
                px[3] = a;
            }
        }
        out_f32
    };

    let rgba16f = pack_rgba16f(&final_f32);
    Ok(HdrLinearImage {
        width: tw,
        height: th,
        kind: HdrKind::None,
        color_space: LinearColorSpace::LinearDisplayP3,
        rgba16f,
        bit_depth,
        max_nits: 203.0,
        profile_label,
    })
}

pub(super) fn orient_interleaved<T: Copy + Default>(
    buf: Vec<T>,
    w: u32,
    h: u32,
    ch: usize,
    orientation: u16,
) -> (Vec<T>, u32, u32) {
    if !(2..=8).contains(&orientation) {
        return (buf, w, h);
    }
    let (sw, sh) = (w as usize, h as usize);
    let (dw, dh) = if (5..=8).contains(&orientation) { (sh, sw) } else { (sw, sh) };
    let mut dst = vec![T::default(); dw * dh * ch];
    for sy in 0..sh {
        for sx in 0..sw {
            let (dx, dy) = match orientation {
                2 => (sw - 1 - sx, sy),
                3 => (sw - 1 - sx, sh - 1 - sy),
                4 => (sx, sh - 1 - sy),
                5 => (sy, sx),
                6 => (sh - 1 - sy, sx),
                7 => (sh - 1 - sy, sw - 1 - sx),
                8 => (sy, sw - 1 - sx),
                _ => (sx, sy),
            };
            let (s, d) = ((sy * sw + sx) * ch, (dy * dw + dx) * ch);
            dst[d..d + ch].copy_from_slice(&buf[s..s + ch]);
        }
    }
    (dst, dw as u32, dh as u32)
}
