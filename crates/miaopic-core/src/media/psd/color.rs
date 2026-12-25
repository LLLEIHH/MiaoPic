//! PSD 通道平面 → sRGB RGBA8（纯 Rust `moxcms`：CMYK 反相、16-bit 大端转换、缩略图前置平面降采样与 Rayon 并行）。

use rayon::prelude::*;

use crate::color_core::{self, ColorCore};
use crate::error::MiaoError;

use super::header::PsdMode;

const PAR_PIXEL_THRESHOLD: usize = 65_536;
const CHUNK_PX: usize = 16_384;

#[derive(Debug)]
pub enum ColorError {
    MissingProfile(String),
    Transform(String),
}

impl std::fmt::Display for ColorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingProfile(m) => write!(f, "{m}"),
            Self::Transform(m) => write!(f, "色彩转换失败: {m}"),
        }
    }
}

impl From<ColorError> for MiaoError {
    fn from(e: ColorError) -> Self {
        match e {
            ColorError::MissingProfile(m) => MiaoError::UnsupportedFormat(m),
            ColorError::Transform(m) => MiaoError::DecodeFailed(m),
        }
    }
}

/// 把通道平面转换为 sRGB RGBA8（全分辨率直出）。
pub fn planes_to_srgb_rgba8(
    planes: &[Vec<u8>],
    width: usize,
    height: usize,
    mode: PsdMode,
    depth: u16,
    use_alpha: bool,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let (rgba, _, _) =
        planes_to_srgb_rgba8_scaled(planes, width, height, mode, depth, use_alpha, embedded_icc, 0)?;
    Ok(rgba)
}

/// 轨 A 缩略图加速：当 `target_edge > 0` 且原图远大于目标边长（> 2×）时，
/// 先在原始通道平面上做整数网格预降采样至 ~2×`target_edge`，再执行 `moxcms` CMYK/ICC 转换，
/// 可将 50MP CMYK PSD 缩略图色彩转换像素量压减 95% 以上。
#[allow(clippy::too_many_arguments)]
pub fn planes_to_srgb_rgba8_scaled(
    planes: &[Vec<u8>],
    width: usize,
    height: usize,
    mode: PsdMode,
    depth: u16,
    use_alpha: bool,
    embedded_icc: Option<&[u8]>,
    target_edge: u32,
) -> Result<(Vec<u8>, usize, usize), ColorError> {
    let (rgba, w, h, _) = planes_to_srgb_rgba8_scaled_with_icc_flag(
        planes,
        width,
        height,
        mode,
        depth,
        use_alpha,
        embedded_icc,
        target_edge,
    )?;
    Ok((rgba, w, h))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn planes_to_srgb_rgba8_scaled_with_icc_flag(
    planes: &[Vec<u8>],
    width: usize,
    height: usize,
    mode: PsdMode,
    depth: u16,
    use_alpha: bool,
    embedded_icc: Option<&[u8]>,
    target_edge: u32,
) -> Result<(Vec<u8>, usize, usize, bool), ColorError> {
    let n = width
        .checked_mul(height)
        .ok_or_else(|| ColorError::Transform("像素数溢出".into()))?;
    if n == 0 {
        return Err(ColorError::Transform("图像尺寸为 0".into()));
    }
    let bps = (depth as usize) / 8;
    if bps == 0 {
        return Err(ColorError::Transform(format!("未支持的位深：{depth}")));
    }
    let need = mode.base_channels();
    if planes.len() < need {
        return Err(ColorError::Transform(format!(
            "通道数不足：需要 {need}，实际 {}",
            planes.len()
        )));
    }
    let total_used = need + usize::from(use_alpha && planes.len() > need);
    for (i, p) in planes.iter().take(total_used).enumerate() {
        let expected = n * bps;
        if p.len() < expected {
            return Err(ColorError::Transform(format!(
                "通道 {i} 长度不足：需要 {expected}，实际 {}",
                p.len()
            )));
        }
    }

    // 超大图缩略图前先在通道平面域降采样到 2×target_edge，避免对数千万像素做全量 CMYK/ICC 查找；
    // 存在 Alpha 通道时按 Alpha 加权（等价于预乘→盒式平均→解预乘），消除透明边缘暗边/脏油墨渗色。
    let pre_edge = (target_edge as usize).saturating_mul(2);
    let owned_scaled: Option<(Vec<Vec<u8>>, usize, usize)> = if pre_edge >= 256
        && width.max(height) > pre_edge
        && matches!(depth, 8 | 16)
    {
        let (dw, dh) = fit_usize(width, height, pre_edge);
        if dw < width || dh < height {
            let alpha_src = (use_alpha && planes.len() > need).then(|| planes[need].as_slice());
            let zero_alpha_fill: u16 = match (mode, bps) {
                // PSD CMYK 反相存储（全 1 = 0% 油墨白底），全透明块回填 0% 油墨
                (PsdMode::Cmyk, 1) => 255,
                (PsdMode::Cmyk, _) => 65_535,
                _ => 0,
            };
            let scaled = planes
                .iter()
                .take(total_used)
                .enumerate()
                .map(|(idx, p)| match alpha_src {
                    Some(ap) if idx < need => downscale_plane_box_alpha_weighted(
                        p,
                        ap,
                        width,
                        height,
                        dw,
                        dh,
                        bps,
                        zero_alpha_fill,
                    ),
                    _ => downscale_plane_box(p, width, height, dw, dh, bps),
                })
                .collect();
            Some((scaled, dw, dh))
        } else {
            None
        }
    } else {
        None
    };

    let (work_planes, work_w, work_h): (&[Vec<u8>], usize, usize) = match &owned_scaled {
        Some((p, dw, dh)) => (p.as_slice(), *dw, *dh),
        None => (planes, width, height),
    };
    let work_n = work_w * work_h;

    let alpha = use_alpha.then(|| work_planes.get(need).map(Vec::as_slice)).flatten();
    let a8 = |i: usize| alpha.map_or(255, |ap| ap[i]);
    let a16 = |i: usize| alpha.map_or(255, |ap| ap[i * 2]);

    let (rgba, used_embedded_icc) = match (mode, depth) {
        (PsdMode::Rgb, 8) => {
            let (rp, gp, bp) = (&work_planes[0], &work_planes[1], &work_planes[2]);
            let mut buf = fill_rgba_chunks(work_n, |i, out| {
                out[0] = rp[i];
                out[1] = gp[i];
                out[2] = bp[i];
                out[3] = a8(i);
            });
            let applied = embedded_icc
                .filter(|b| !b.is_empty())
                .is_some_and(|icc| color_core::convert_rgba8_icc_to_srgb8_inplace(&mut buf, icc));
            (buf, applied)
        }
        (PsdMode::Rgb, 16) => {
            let (rp, gp, bp) = (&work_planes[0], &work_planes[1], &work_planes[2]);
            let mut rgb16 = vec![0u16; work_n * 3];
            let pack = |start: usize, dst: &mut [u16]| {
                for (i, px) in dst.chunks_exact_mut(3).enumerate() {
                    let o = (start + i) * 2;
                    px[0] = u16::from_be_bytes([rp[o], rp[o + 1]]);
                    px[1] = u16::from_be_bytes([gp[o], gp[o + 1]]);
                    px[2] = u16::from_be_bytes([bp[o], bp[o + 1]]);
                }
            };
            if work_n >= PAR_PIXEL_THRESHOLD {
                rgb16
                    .par_chunks_mut(CHUNK_PX * 3)
                    .enumerate()
                    .for_each(|(ci, dst)| pack(ci * CHUNK_PX, dst));
            } else {
                pack(0, &mut rgb16);
            }
            let applied = embedded_icc
                .filter(|b| !b.is_empty() && !ColorCore::is_identity_srgb_icc(b))
                .is_some_and(|icc| {
                    moxcms::ColorProfile::new_from_slice(icc)
                        .is_ok_and(|p| p.color_space == moxcms::DataColorSpace::Rgb)
                });
            let buf = color_core::convert_rgb16_to_srgb8(&rgb16, work_n, embedded_icc, a16)
                .map_err(ColorError::Transform)?;
            (buf, applied)
        }
        (PsdMode::Cmyk, 8) => {
            let (cp, mp, yp, kp) = (
                &work_planes[0],
                &work_planes[1],
                &work_planes[2],
                &work_planes[3],
            );
            let (transform, applied) = ColorCore::global()
                .resolve_cmyk8_to_srgb_transform_flagged(embedded_icc)
                .map_err(ColorError::Transform)?;
            // PSD CMYK 反相存储（255 = 0% 油墨），送入 moxcms 前按位取反（等价 255 - v）
            let buf = transform_cmyk8_planes(work_n, &transform, a8, |i| [!cp[i], !mp[i], !yp[i], !kp[i]])?;
            (buf, applied)
        }
        (PsdMode::Cmyk, 16) => {
            let (cp, mp, yp, kp) = (
                &work_planes[0],
                &work_planes[1],
                &work_planes[2],
                &work_planes[3],
            );
            let (transform, applied) = ColorCore::global()
                .resolve_cmyk16_to_srgb_transform_flagged(embedded_icc)
                .map_err(ColorError::Transform)?;
            // 大端 u16 按位取反（等价 65535 - v）
            let buf = transform_cmyk16_planes(work_n, &transform, a16, |i| {
                let o = i * 2;
                [
                    !u16::from_be_bytes([cp[o], cp[o + 1]]),
                    !u16::from_be_bytes([mp[o], mp[o + 1]]),
                    !u16::from_be_bytes([yp[o], yp[o + 1]]),
                    !u16::from_be_bytes([kp[o], kp[o + 1]]),
                ]
            })?;
            (buf, applied)
        }
        (PsdMode::Grayscale, 8) => {
            let gp = &work_planes[0];
            let buf = fill_rgba_chunks(work_n, |i, out| {
                let g = gp[i];
                out[..3].fill(g);
                out[3] = a8(i);
            });
            (buf, false)
        }
        (PsdMode::Grayscale, 16) => {
            let gp = &work_planes[0];
            let buf = fill_rgba_chunks(work_n, |i, out| {
                let g = gp[i * 2];
                out[..3].fill(g);
                out[3] = a16(i);
            });
            (buf, false)
        }
        (m, d) => {
            return Err(ColorError::Transform(format!(
                "未支持的组合：{m:?} + {d}-bit"
            )));
        }
    };

    Ok((rgba, work_w, work_h, used_embedded_icc))
}

fn fit_usize(w: usize, h: usize, max_edge: usize) -> (usize, usize) {
    let long = w.max(h);
    if max_edge == 0 || long <= max_edge {
        return (w, h);
    }
    let scale = max_edge as f64 / long as f64;
    let dw = ((w as f64 * scale).round() as usize).clamp(1, max_edge);
    let dh = ((h as f64 * scale).round() as usize).clamp(1, max_edge);
    (dw, dh)
}

/// Alpha 加权单通道盒式降采样（等价于预乘→盒式平均→解预乘，兼容 RGB/Gray 及反相 CMYK）。
#[allow(clippy::too_many_arguments)]
fn downscale_plane_box_alpha_weighted(
    src: &[u8],
    alpha: &[u8],
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
    bps: usize,
    zero_alpha_fill: u16,
) -> Vec<u8> {
    let mut dst = vec![0u8; dw * dh * bps];
    let row_fn = |dy: usize, dst_row: &mut [u8]| {
        let y0 = dy * sh / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = dx * sw / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            if bps == 1 {
                let mut sum_c = 0u64;
                let mut sum_a = 0u64;
                for sy in y0..y1 {
                    let row_off = sy * sw;
                    for sx in x0..x1 {
                        let idx = row_off + sx;
                        let a = u64::from(alpha[idx]);
                        if a > 0 {
                            sum_c += u64::from(src[idx]) * a;
                            sum_a += a;
                        }
                    }
                }
                dst_row[dx] = (sum_c + sum_a / 2)
                    .checked_div(sum_a)
                    .map_or(zero_alpha_fill as u8, |v| v.min(255) as u8);
            } else {
                let mut sum_c = 0u128;
                let mut sum_a = 0u128;
                for sy in y0..y1 {
                    let row_off = sy * sw;
                    for sx in x0..x1 {
                        let o = (row_off + sx) * 2;
                        let a = u128::from(u16::from_be_bytes([alpha[o], alpha[o + 1]]));
                        if a > 0 {
                            let c = u128::from(u16::from_be_bytes([src[o], src[o + 1]]));
                            sum_c += c * a;
                            sum_a += a;
                        }
                    }
                }
                let avg = (sum_c + sum_a / 2)
                    .checked_div(sum_a)
                    .map_or(zero_alpha_fill, |v| v.min(65_535) as u16);
                let be = avg.to_be_bytes();
                dst_row[dx * 2] = be[0];
                dst_row[dx * 2 + 1] = be[1];
            }
        }
    };
    if dw * dh >= PAR_PIXEL_THRESHOLD {
        dst.par_chunks_mut(dw * bps)
            .enumerate()
            .for_each(|(dy, row)| row_fn(dy, row));
    } else {
        for (dy, row) in dst.chunks_exact_mut(dw * bps).enumerate() {
            row_fn(dy, row);
        }
    }
    dst
}

/// 单通道快速盒式降采样（8-bit 与 16-bit 大端通用），用于超大 CMYK PSD 缩略图前置减像素。
fn downscale_plane_box(
    src: &[u8],
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
    bps: usize,
) -> Vec<u8> {
    let mut dst = vec![0u8; dw * dh * bps];
    let row_fn = |dy: usize, dst_row: &mut [u8]| {
        let y0 = dy * sh / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = dx * sw / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let mut sum = 0u64;
            let mut cnt = 0u64;
            if bps == 1 {
                for sy in y0..y1 {
                    let row_off = sy * sw;
                    for sx in x0..x1 {
                        sum += u64::from(src[row_off + sx]);
                        cnt += 1;
                    }
                }
                dst_row[dx] = ((sum + cnt / 2) / cnt.max(1)) as u8;
            } else {
                for sy in y0..y1 {
                    let row_off = sy * sw;
                    for sx in x0..x1 {
                        let o = (row_off + sx) * 2;
                        sum += u64::from(u16::from_be_bytes([src[o], src[o + 1]]));
                        cnt += 1;
                    }
                }
                let avg = ((sum + cnt / 2) / cnt.max(1)).min(65_535) as u16;
                let be = avg.to_be_bytes();
                dst_row[dx * 2] = be[0];
                dst_row[dx * 2 + 1] = be[1];
            }
        }
    };
    if dw * dh >= PAR_PIXEL_THRESHOLD {
        dst.par_chunks_mut(dw * bps)
            .enumerate()
            .for_each(|(dy, row)| row_fn(dy, row));
    } else {
        for (dy, row) in dst.chunks_exact_mut(dw * bps).enumerate() {
            row_fn(dy, row);
        }
    }
    dst
}

fn fill_rgba_chunks(n: usize, per_pixel: impl Fn(usize, &mut [u8]) + Sync) -> Vec<u8> {
    let mut rgba = vec![0u8; n * 4];
    let run_chunk = |start: usize, dst: &mut [u8]| {
        for (i, px) in dst.chunks_exact_mut(4).enumerate() {
            per_pixel(start + i, px);
        }
    };
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .enumerate()
            .for_each(|(ci, dst)| run_chunk(ci * CHUNK_PX, dst));
    } else {
        run_chunk(0, &mut rgba);
    }
    rgba
}

fn transform_cmyk8_planes(
    n: usize,
    transform: &std::sync::Arc<moxcms::Transform8BitExecutor>,
    alpha_at: impl Fn(usize) -> u8 + Sync,
    pack_cmyk: impl Fn(usize) -> [u8; 4] + Sync,
) -> Result<Vec<u8>, ColorError> {
    let mut rgba = vec![0u8; n * 4];
    let run_chunk = |start: usize, dst_rgba: &mut [u8], src_buf: &mut Vec<u8>, rgb_buf: &mut Vec<u8>| -> Result<(), ColorError> {
        let count = dst_rgba.len() / 4;
        src_buf.clear();
        src_buf.reserve(count * 4);
        for i in 0..count {
            src_buf.extend_from_slice(&pack_cmyk(start + i));
        }
        rgb_buf.resize(count * 3, 0);
        transform
            .transform(src_buf, rgb_buf)
            .map_err(|e| ColorError::Transform(format!("PSD CMYK8→sRGB 变换失败: {e:?}")))?;
        for (i, (px, rgb)) in dst_rgba
            .chunks_exact_mut(4)
            .zip(rgb_buf.chunks_exact(3))
            .enumerate()
        {
            px[0] = rgb[0];
            px[1] = rgb[1];
            px[2] = rgb[2];
            px[3] = alpha_at(start + i);
        }
        Ok(())
    };
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4).enumerate().try_for_each_init(
            || (Vec::with_capacity(CHUNK_PX * 4), Vec::with_capacity(CHUNK_PX * 3)),
            |(s, d), (ci, dst)| run_chunk(ci * CHUNK_PX, dst, s, d),
        )?;
    } else {
        let (mut s, mut d) = (Vec::with_capacity(n * 4), Vec::with_capacity(n * 3));
        run_chunk(0, &mut rgba, &mut s, &mut d)?;
    }
    Ok(rgba)
}

fn transform_cmyk16_planes(
    n: usize,
    transform: &std::sync::Arc<moxcms::Transform16BitExecutor>,
    alpha_at: impl Fn(usize) -> u8 + Sync,
    pack_cmyk: impl Fn(usize) -> [u16; 4] + Sync,
) -> Result<Vec<u8>, ColorError> {
    let mut rgba = vec![0u8; n * 4];
    let run_chunk =
        |start: usize, dst_rgba: &mut [u8], src_buf: &mut Vec<u16>, rgb_buf: &mut Vec<u16>| -> Result<(), ColorError> {
            let count = dst_rgba.len() / 4;
            src_buf.clear();
            src_buf.reserve(count * 4);
            for i in 0..count {
                src_buf.extend_from_slice(&pack_cmyk(start + i));
            }
            rgb_buf.resize(count * 3, 0);
            transform
                .transform(src_buf, rgb_buf)
                .map_err(|e| ColorError::Transform(format!("PSD CMYK16→sRGB 变换失败: {e:?}")))?;
            for (i, (px, rgb)) in dst_rgba
                .chunks_exact_mut(4)
                .zip(rgb_buf.chunks_exact(3))
                .enumerate()
            {
                px[0] = ((u32::from(rgb[0]) * 255 + 32_768) / 65_535) as u8;
                px[1] = ((u32::from(rgb[1]) * 255 + 32_768) / 65_535) as u8;
                px[2] = ((u32::from(rgb[2]) * 255 + 32_768) / 65_535) as u8;
                px[3] = alpha_at(start + i);
            }
            Ok(())
        };
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4).enumerate().try_for_each_init(
            || (Vec::with_capacity(CHUNK_PX * 4), Vec::with_capacity(CHUNK_PX * 3)),
            |(s, d), (ci, dst)| run_chunk(ci * CHUNK_PX, dst, s, d),
        )?;
    } else {
        let (mut s, mut d) = (Vec::with_capacity(n * 4), Vec::with_capacity(n * 3));
        run_chunk(0, &mut rgba, &mut s, &mut d)?;
    }
    Ok(rgba)
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
