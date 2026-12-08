//! 通道平面 → sRGB RGBA8。
//!
//! ## 关键细节（都是真实踩过的坑）
//!
//! 1. **CMYK 反相**：PSD 里 CMYK 通道是**反相存储**的（255/65535 代表 0% 油墨），
//!    而 lcms2 期望正向值。送入前必须 `255 - v` / `65535 - v`。
//!    漏了这步，整图会变成照片负片。
//!
//! 2. **16-bit 大端**：PSD 的 16-bit 样本是 Big-Endian，转 u16 时用
//!    `u16::from_be_bytes`。
//!
//! 3. **平面转交错**：PSD 按通道连续存放（先全部 R，再全部 G…），
//!    需重排成 `RGBRGB…`。
//!
//! 4. **透明通道**：只有当 `layer_count < 0` 时第 4 通道才是真 alpha，
//!    这个判断在 [`super::header`] 完成，这里只用结果。

use lcms2::{Flags, Intent, PixelFormat, Profile, Transform};
use rayon::prelude::*;

use crate::error::MiaoError;
use crate::media::decode::is_identity_srgb_icc;

use super::header::PsdMode;
use super::icc;

const PAR_PIXEL_THRESHOLD: usize = 65_536;
const CHUNK_PX: usize = 16_384;

/// 色彩转换失败原因。
#[derive(Debug)]
pub enum ColorError {
    /// 缺少 ICC，无法正确转换，应降级 Tier 2
    MissingProfile(String),
    /// lcms2 无法解析 profile 或建立变换
    Transform(String),
}

impl std::fmt::Display for ColorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ColorError::MissingProfile(m) => write!(f, "{m}"),
            ColorError::Transform(m) => write!(f, "色彩转换失败: {m}"),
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

/// 把通道平面转换为 sRGB RGBA8。
///
/// `planes` 顺序为 `[C0, C1, C2, (C3), (A)]`，长度均为 `pixel_count * bytes_per_sample`。
pub fn planes_to_srgb_rgba8(
    planes: &[Vec<u8>],
    width: usize,
    height: usize,
    mode: PsdMode,
    depth: u16,
    use_alpha: bool,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let pixel_count = width
        .checked_mul(height)
        .ok_or_else(|| ColorError::Transform("像素数溢出".into()))?;
    if pixel_count == 0 {
        return Err(ColorError::Transform("图像尺寸为 0".into()));
    }

    let bps = (depth as usize) / 8;
    let need = mode.base_channels();
    if planes.len() < need {
        return Err(ColorError::Transform(format!(
            "通道数不足：需要 {need}，实际 {}",
            planes.len()
        )));
    }
    for (i, p) in planes.iter().take(need + usize::from(use_alpha)).enumerate() {
        let expected = pixel_count * bps;
        if p.len() < expected {
            return Err(ColorError::Transform(format!(
                "通道 {i} 长度不足：需要 {expected}，实际 {}",
                p.len()
            )));
        }
    }

    let alpha_plane = if use_alpha { planes.get(need).map(Vec::as_slice) } else { None };

    // 各模式直接写目标 RGBA8（省去整幅 width×height×3 RGB8 中间缓冲，100MP 大图立省 ~300MB 峰值堆内存）
    match (mode, depth) {
        (PsdMode::Rgb, 8) => rgb8_to_rgba8(
            &planes[0],
            &planes[1],
            &planes[2],
            alpha_plane,
            pixel_count,
            embedded_icc,
        ),
        (PsdMode::Rgb, 16) => rgb16_to_rgba8(
            &planes[0],
            &planes[1],
            &planes[2],
            alpha_plane,
            pixel_count,
            embedded_icc,
        ),
        (PsdMode::Cmyk, 8) => cmyk8_to_rgba8(
            &planes[0],
            &planes[1],
            &planes[2],
            &planes[3],
            alpha_plane,
            pixel_count,
            embedded_icc,
        ),
        (PsdMode::Cmyk, 16) => cmyk16_to_rgba8(
            &planes[0],
            &planes[1],
            &planes[2],
            &planes[3],
            alpha_plane,
            pixel_count,
            embedded_icc,
        ),
        (PsdMode::Grayscale, 8) => Ok(gray8_to_rgba8(&planes[0], alpha_plane, pixel_count)),
        (PsdMode::Grayscale, 16) => Ok(gray16_to_rgba8(&planes[0], alpha_plane, pixel_count)),
        (m, d) => Err(ColorError::Transform(format!(
            "未支持的组合：{m:?} + {d}-bit"
        ))),
    }
}

#[inline]
fn alpha_at_8(alpha_plane: Option<&[u8]>, gi: usize) -> u8 {
    alpha_plane.map_or(255, |ap| ap[gi])
}

#[inline]
fn alpha_at_16(alpha_plane: Option<&[u8]>, gi: usize) -> u8 {
    alpha_plane.map_or(255, |ap| ap[gi * 2])
}

#[inline]
fn u16_be_to_u8(hi: u8, lo: u8) -> u8 {
    let v = u32::from(u16::from_be_bytes([hi, lo]));
    ((v * 255 + 32_768) / 65_535) as u8
}

/// 若内嵌 ICC 为有效非恒等 sRGB 的 RGB Profile，则构建无锁 `Sync` 变换（`ThreadContext` + `NO_CACHE`）。
fn build_rgb_icc_transform<Src: lcms2::Pod, Dst: lcms2::Pod>(
    embedded_icc: Option<&[u8]>,
    in_fmt: PixelFormat,
    label: &str,
) -> Result<Option<Transform<Src, Dst, lcms2::ThreadContext, lcms2::DisallowCache>>, ColorError> {
    let Some(icc_bytes) = embedded_icc.filter(|b| !b.is_empty()) else {
        return Ok(None);
    };
    if is_identity_srgb_icc(icc_bytes) {
        return Ok(None);
    }
    let ctx = lcms2::ThreadContext::new();
    let Ok(in_prof) = Profile::new_icc_context(&ctx, icc_bytes) else {
        return Ok(None);
    };
    if in_prof.color_space() != lcms2::ColorSpaceSignature::RgbData {
        return Ok(None);
    }
    let srgb = Profile::new_srgb_context(&ctx);
    let t = Transform::<Src, Dst, lcms2::ThreadContext, lcms2::DisallowCache>::new_flags_context(
        &ctx,
        &in_prof,
        in_fmt,
        &srgb,
        PixelFormat::RGB_8,
        Intent::Perceptual,
        Flags::NO_CACHE,
    )
    .map_err(|e| ColorError::Transform(format!("{label} 变换创建失败: {e:?}")))?;
    Ok(Some(t))
}

/// RGB 8-bit：sRGB 恒等短路直出，广色域内嵌 ICC 走 `ThreadContext` + `NO_CACHE` + Rayon 分块并发。
fn rgb8_to_rgba8(
    rp: &[u8],
    gp: &[u8],
    bp: &[u8],
    alpha_plane: Option<&[u8]>,
    n: usize,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let mut rgba = vec![0u8; n * 4];
    let transform = build_rgb_icc_transform::<[u8; 3], [u8; 3]>(
        embedded_icc,
        PixelFormat::RGB_8,
        "RGB8",
    )?;

    if let Some(t) = transform {
        if n >= PAR_PIXEL_THRESHOLD {
            rgba.par_chunks_mut(CHUNK_PX * 4)
                .enumerate()
                .for_each_init(
                    || vec![[0u8; 3]; CHUNK_PX],
                    |buf, (chunk_idx, dst_rgba)| {
                        let start = chunk_idx * CHUNK_PX;
                        let count = dst_rgba.len() / 4;
                        for (i, slot) in buf.iter_mut().enumerate().take(count) {
                            let gi = start + i;
                            *slot = [rp[gi], gp[gi], bp[gi]];
                        }
                        t.transform_in_place(&mut buf[..count]);
                        for (i, (px, out_px)) in buf
                            .iter()
                            .take(count)
                            .zip(dst_rgba.chunks_exact_mut(4))
                            .enumerate()
                        {
                            out_px[0] = px[0];
                            out_px[1] = px[1];
                            out_px[2] = px[2];
                            out_px[3] = alpha_at_8(alpha_plane, start + i);
                        }
                    },
                );
        } else {
            let mut buf: Vec<[u8; 3]> = (0..n).map(|i| [rp[i], gp[i], bp[i]]).collect();
            t.transform_in_place(&mut buf);
            for (i, (px, out_px)) in buf.iter().zip(rgba.chunks_exact_mut(4)).enumerate() {
                out_px[0] = px[0];
                out_px[1] = px[1];
                out_px[2] = px[2];
                out_px[3] = alpha_at_8(alpha_plane, i);
            }
        }
        return Ok(rgba);
    }

    // sRGB 恒等快路径：零 lcms2 调用直接平面交错
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .enumerate()
            .for_each(|(chunk_idx, dst_rgba)| {
                let start = chunk_idx * CHUNK_PX;
                for (i, out_px) in dst_rgba.chunks_exact_mut(4).enumerate() {
                    let gi = start + i;
                    out_px[0] = rp[gi];
                    out_px[1] = gp[gi];
                    out_px[2] = bp[gi];
                    out_px[3] = alpha_at_8(alpha_plane, gi);
                }
            });
    } else {
        for (i, out_px) in rgba.chunks_exact_mut(4).enumerate() {
            out_px[0] = rp[i];
            out_px[1] = gp[i];
            out_px[2] = bp[i];
            out_px[3] = alpha_at_8(alpha_plane, i);
        }
    }
    Ok(rgba)
}

/// RGB 16-bit：大端样本转 sRGB RGBA8。
///
/// - 无内嵌 ICC 或内嵌标准 sRGB 时走零 lcms2 整数快路径（Rayon 并行）；
/// - 含广色域 ICC（如 Display P3 / AdobeRGB）时走 `ThreadContext` + `NO_CACHE` + Rayon 分块并发，
///   消除整图 `[u8; 6]`/`[u8; 3]` 巨型中间分配并正确交换 PSD 大端字节序。
fn rgb16_to_rgba8(
    rp: &[u8],
    gp: &[u8],
    bp: &[u8],
    alpha_plane: Option<&[u8]>,
    n: usize,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let mut rgba = vec![0u8; n * 4];
    let transform = build_rgb_icc_transform::<[u8; 6], [u8; 3]>(
        embedded_icc,
        PixelFormat::RGB_16,
        "RGB16",
    )?;

    if let Some(t) = transform {
        if n >= PAR_PIXEL_THRESHOLD {
            rgba.par_chunks_mut(CHUNK_PX * 4)
                .enumerate()
                .for_each_init(
                    || (vec![[0u8; 6]; CHUNK_PX], vec![[0u8; 3]; CHUNK_PX]),
                    |(src_buf, dst_buf), (chunk_idx, dst_rgba)| {
                        let start = chunk_idx * CHUNK_PX;
                        let count = dst_rgba.len() / 4;
                        for (i, slot) in src_buf.iter_mut().enumerate().take(count) {
                            let off = (start + i) * 2;
                            // PSD 大端 [hi, lo] → lcms2 小端 [lo, hi]
                            *slot = [
                                rp[off + 1],
                                rp[off],
                                gp[off + 1],
                                gp[off],
                                bp[off + 1],
                                bp[off],
                            ];
                        }
                        t.transform_pixels(&src_buf[..count], &mut dst_buf[..count]);
                        for (i, (px, out_px)) in dst_buf
                            .iter()
                            .take(count)
                            .zip(dst_rgba.chunks_exact_mut(4))
                            .enumerate()
                        {
                            out_px[0] = px[0];
                            out_px[1] = px[1];
                            out_px[2] = px[2];
                            out_px[3] = alpha_at_16(alpha_plane, start + i);
                        }
                    },
                );
        } else {
            let mut src: Vec<[u8; 6]> = Vec::with_capacity(n);
            for i in 0..n {
                let off = i * 2;
                src.push([
                    rp[off + 1],
                    rp[off],
                    gp[off + 1],
                    gp[off],
                    bp[off + 1],
                    bp[off],
                ]);
            }
            let mut dst: Vec<[u8; 3]> = vec![[0u8; 3]; n];
            t.transform_pixels(&src, &mut dst);
            for (i, (px, out_px)) in dst.iter().zip(rgba.chunks_exact_mut(4)).enumerate() {
                out_px[0] = px[0];
                out_px[1] = px[1];
                out_px[2] = px[2];
                out_px[3] = alpha_at_16(alpha_plane, i);
            }
        }
        return Ok(rgba);
    }

    // sRGB 16-bit 恒等快路径：零 lcms2 变换、零中间缓冲
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .enumerate()
            .for_each(|(chunk_idx, dst_rgba)| {
                let start = chunk_idx * CHUNK_PX;
                for (i, out_px) in dst_rgba.chunks_exact_mut(4).enumerate() {
                    let gi = start + i;
                    let off = gi * 2;
                    out_px[0] = u16_be_to_u8(rp[off], rp[off + 1]);
                    out_px[1] = u16_be_to_u8(gp[off], gp[off + 1]);
                    out_px[2] = u16_be_to_u8(bp[off], bp[off + 1]);
                    out_px[3] = alpha_at_16(alpha_plane, gi);
                }
            });
    } else {
        for (i, out_px) in rgba.chunks_exact_mut(4).enumerate() {
            let off = i * 2;
            out_px[0] = u16_be_to_u8(rp[off], rp[off + 1]);
            out_px[1] = u16_be_to_u8(gp[off], gp[off + 1]);
            out_px[2] = u16_be_to_u8(bp[off], bp[off + 1]);
            out_px[3] = alpha_at_16(alpha_plane, i);
        }
    }
    Ok(rgba)
}

/// CMYK 8-bit → sRGB RGBA8。**含 PSD 反相修正**，仅构建 1 次无缓存 `Sync` 变换并由 Rayon 多核共享并发执行。
fn cmyk8_to_rgba8(
    cp: &[u8],
    mp: &[u8],
    yp: &[u8],
    kp: &[u8],
    alpha_plane: Option<&[u8]>,
    n: usize,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let icc_bytes = icc::pick_cmyk_icc(embedded_icc);
    let ctx = lcms2::ThreadContext::new();
    let in_prof = Profile::new_icc_context(&ctx, icc_bytes)
        .map_err(|e| ColorError::Transform(format!("CMYK profile 解析失败: {e:?}")))?;
    let srgb = Profile::new_srgb_context(&ctx);

    let t = Transform::<[u8; 4], [u8; 3], lcms2::ThreadContext, lcms2::DisallowCache>::new_flags_context(
        &ctx,
        &in_prof,
        PixelFormat::CMYK_8,
        &srgb,
        PixelFormat::RGB_8,
        Intent::Perceptual,
        Flags::NO_CACHE,
    )
    .map_err(|e| ColorError::Transform(format!("CMYK8 变换创建失败: {e:?}")))?;

    let mut rgba = vec![0u8; n * 4];
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .enumerate()
            .for_each_init(
                || (vec![[0u8; 4]; CHUNK_PX], vec![[0u8; 3]; CHUNK_PX]),
                |(src_buf, dst_buf), (chunk_idx, dst_rgba)| {
                    let start = chunk_idx * CHUNK_PX;
                    let count = dst_rgba.len() / 4;
                    for (i, slot) in src_buf.iter_mut().enumerate().take(count) {
                        let gi = start + i;
                        *slot = [
                            255u8.wrapping_sub(cp[gi]),
                            255u8.wrapping_sub(mp[gi]),
                            255u8.wrapping_sub(yp[gi]),
                            255u8.wrapping_sub(kp[gi]),
                        ];
                    }
                    t.transform_pixels(&src_buf[..count], &mut dst_buf[..count]);
                    for (i, (px, out_px)) in dst_buf
                        .iter()
                        .take(count)
                        .zip(dst_rgba.chunks_exact_mut(4))
                        .enumerate()
                    {
                        out_px[0] = px[0];
                        out_px[1] = px[1];
                        out_px[2] = px[2];
                        out_px[3] = alpha_at_8(alpha_plane, start + i);
                    }
                },
            );
        return Ok(rgba);
    }

    let mut src: Vec<[u8; 4]> = Vec::with_capacity(n);
    for i in 0..n {
        src.push([
            255u8.wrapping_sub(cp[i]),
            255u8.wrapping_sub(mp[i]),
            255u8.wrapping_sub(yp[i]),
            255u8.wrapping_sub(kp[i]),
        ]);
    }
    let mut dst: Vec<[u8; 3]> = vec![[0u8; 3]; n];
    t.transform_pixels(&src, &mut dst);
    for (i, (px, out_px)) in dst.iter().zip(rgba.chunks_exact_mut(4)).enumerate() {
        out_px[0] = px[0];
        out_px[1] = px[1];
        out_px[2] = px[2];
        out_px[3] = alpha_at_8(alpha_plane, i);
    }
    Ok(rgba)
}

/// CMYK 16-bit → sRGB RGBA8。含反相 + 大端转小端，全面走 `ThreadContext` + `NO_CACHE` + Rayon 分块并发。
fn cmyk16_to_rgba8(
    cp: &[u8],
    mp: &[u8],
    yp: &[u8],
    kp: &[u8],
    alpha_plane: Option<&[u8]>,
    n: usize,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let icc_bytes = icc::pick_cmyk_icc(embedded_icc);
    let ctx = lcms2::ThreadContext::new();
    let in_prof = Profile::new_icc_context(&ctx, icc_bytes)
        .map_err(|e| ColorError::Transform(format!("CMYK profile 解析失败: {e:?}")))?;
    let srgb = Profile::new_srgb_context(&ctx);

    let t = Transform::<[u8; 8], [u8; 3], lcms2::ThreadContext, lcms2::DisallowCache>::new_flags_context(
        &ctx,
        &in_prof,
        PixelFormat::CMYK_16,
        &srgb,
        PixelFormat::RGB_8,
        Intent::Perceptual,
        Flags::NO_CACHE,
    )
    .map_err(|e| ColorError::Transform(format!("CMYK16 变换创建失败: {e:?}")))?;

    let mut rgba = vec![0u8; n * 4];
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .enumerate()
            .for_each_init(
                || (vec![[0u8; 8]; CHUNK_PX], vec![[0u8; 3]; CHUNK_PX]),
                |(src_buf, dst_buf), (chunk_idx, dst_rgba)| {
                    let start = chunk_idx * CHUNK_PX;
                    let count = dst_rgba.len() / 4;
                    for (i, slot) in src_buf.iter_mut().enumerate().take(count) {
                        let off = (start + i) * 2;
                        // 大端 [hi,lo] → 小端 [lo',hi']，其中 ' 表示按位取反（等价于 65535 - v）
                        *slot = [
                            !cp[off + 1],
                            !cp[off],
                            !mp[off + 1],
                            !mp[off],
                            !yp[off + 1],
                            !yp[off],
                            !kp[off + 1],
                            !kp[off],
                        ];
                    }
                    t.transform_pixels(&src_buf[..count], &mut dst_buf[..count]);
                    for (i, (px, out_px)) in dst_buf
                        .iter()
                        .take(count)
                        .zip(dst_rgba.chunks_exact_mut(4))
                        .enumerate()
                    {
                        out_px[0] = px[0];
                        out_px[1] = px[1];
                        out_px[2] = px[2];
                        out_px[3] = alpha_at_16(alpha_plane, start + i);
                    }
                },
            );
        return Ok(rgba);
    }

    let mut src: Vec<[u8; 8]> = Vec::with_capacity(n);
    for i in 0..n {
        let off = i * 2;
        src.push([
            !cp[off + 1],
            !cp[off],
            !mp[off + 1],
            !mp[off],
            !yp[off + 1],
            !yp[off],
            !kp[off + 1],
            !kp[off],
        ]);
    }
    let mut dst: Vec<[u8; 3]> = vec![[0u8; 3]; n];
    t.transform_pixels(&src, &mut dst);
    for (i, (px, out_px)) in dst.iter().zip(rgba.chunks_exact_mut(4)).enumerate() {
        out_px[0] = px[0];
        out_px[1] = px[1];
        out_px[2] = px[2];
        out_px[3] = alpha_at_16(alpha_plane, i);
    }
    Ok(rgba)
}

/// 灰度 8-bit → RGBA8。
fn gray8_to_rgba8(gp: &[u8], alpha_plane: Option<&[u8]>, n: usize) -> Vec<u8> {
    let mut rgba = vec![0u8; n * 4];
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .enumerate()
            .for_each(|(chunk_idx, dst_rgba)| {
                let start = chunk_idx * CHUNK_PX;
                for (i, out_px) in dst_rgba.chunks_exact_mut(4).enumerate() {
                    let gi = start + i;
                    let g = gp[gi];
                    out_px[0] = g;
                    out_px[1] = g;
                    out_px[2] = g;
                    out_px[3] = alpha_at_8(alpha_plane, gi);
                }
            });
    } else {
        for (i, out_px) in rgba.chunks_exact_mut(4).enumerate() {
            let g = gp[i];
            out_px[0] = g;
            out_px[1] = g;
            out_px[2] = g;
            out_px[3] = alpha_at_8(alpha_plane, i);
        }
    }
    rgba
}

/// 灰度 16-bit → RGBA8（取高字节，等价于 v/256）。
fn gray16_to_rgba8(gp: &[u8], alpha_plane: Option<&[u8]>, n: usize) -> Vec<u8> {
    let mut rgba = vec![0u8; n * 4];
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .enumerate()
            .for_each(|(chunk_idx, dst_rgba)| {
                let start = chunk_idx * CHUNK_PX;
                for (i, out_px) in dst_rgba.chunks_exact_mut(4).enumerate() {
                    let gi = start + i;
                    let g = gp[gi * 2];
                    out_px[0] = g;
                    out_px[1] = g;
                    out_px[2] = g;
                    out_px[3] = alpha_at_16(alpha_plane, gi);
                }
            });
    } else {
        for (i, out_px) in rgba.chunks_exact_mut(4).enumerate() {
            let g = gp[i * 2];
            out_px[0] = g;
            out_px[1] = g;
            out_px[2] = g;
            out_px[3] = alpha_at_16(alpha_plane, i);
        }
    }
    rgba
}

/// lcms2 渲染意图（供文档与未来配置项引用）。
pub fn default_intent() -> Intent {
    Intent::Perceptual
}

/// lcms2 标志位（黑点补偿，避免暗部死黑）。
pub fn default_flags() -> Flags {
    Flags::BLACKPOINT_COMPENSATION
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
