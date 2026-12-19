//! 基于 `moxcms` 的高性能像素色彩变换、OkLCh 保色相色域软膝压缩与 1 LSB TPDF 防断层抖动。

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use moxcms::{
    BarycentricWeightScale, ColorProfile, DataColorSpace, InterpolationMethod, Layout, Oklab,
    RenderingIntent, Rgb, Transform16BitExecutor, Transform8BitExecutor, TransformExecutor,
    TransformOptions,
};
use parking_lot::Mutex;
use rayon::prelude::*;

use crate::media::hdr::math::linear_to_srgb;

use super::ColorCore;

const PAR_PIXEL_THRESHOLD: usize = 65_536;
const CHUNK_PX: usize = 16_384;

/// 印刷 CMYK / CLUT 变换参数：四面体插值 + 高精度重心权重 + Perceptual 渲染意图（保留暗部层次）。
pub fn cmyk_transform_options() -> TransformOptions {
    TransformOptions {
        rendering_intent: RenderingIntent::Perceptual,
        allow_use_cicp_transfer: true,
        prefer_fixed_point: false,
        interpolation_method: InterpolationMethod::Tetrahedral,
        barycentric_weight_scale: BarycentricWeightScale::High,
        allow_extended_range_rgb_xyz: false,
    }
}

/// 常规 RGB ICC 变换参数。
pub fn rgb_transform_options(extended: bool) -> TransformOptions {
    TransformOptions {
        rendering_intent: RenderingIntent::Perceptual,
        allow_use_cicp_transfer: true,
        prefer_fixed_point: !extended,
        interpolation_method: InterpolationMethod::Tetrahedral,
        barycentric_weight_scale: BarycentricWeightScale::High,
        allow_extended_range_rgb_xyz: extended,
    }
}

/// 判断给定 RGB Profile 是否明显广于 sRGB（Display P3 / Adobe RGB / BT.2020 / ProPhoto 等，兼容 LUT-only ICC v4）。
pub fn is_wide_gamut_rgb_profile(prof: &ColorProfile) -> bool {
    if prof.color_space != DataColorSpace::Rgb {
        return false;
    }
    if let Some(cicp) = prof.cicp {
        if !matches!(cicp.color_primaries, moxcms::CicpColorPrimaries::Bt709) {
            return true;
        }
    }
    // 矩阵型 RGB Profile（非零 colorants）：直接比对 D50 基色与标准 sRGB 的色度偏离度
    let colorants_present = prof.red_colorant.x.abs()
        + prof.red_colorant.y.abs()
        + prof.green_colorant.x.abs()
        + prof.green_colorant.y.abs()
        + prof.blue_colorant.x.abs()
        + prof.blue_colorant.y.abs()
        > 1e-4;
    if prof.is_matrix_shaper() && colorants_present {
        let srgb = ColorProfile::new_srgb();
        let dr = (prof.red_colorant.x - srgb.red_colorant.x).abs()
            + (prof.red_colorant.y - srgb.red_colorant.y).abs();
        let dg = (prof.green_colorant.x - srgb.green_colorant.x).abs()
            + (prof.green_colorant.y - srgb.green_colorant.y).abs();
        let db = (prof.blue_colorant.x - srgb.blue_colorant.x).abs()
            + (prof.blue_colorant.y - srgb.blue_colorant.y).abs();
        return (dr + dg + db) > 0.045;
    }
    // LUT-only ICC v4 Profile（矩阵 colorants 为全 0）：探针评估纯 R/G/B 顶点在线性 sRGB 扩展域中的落点
    let linear_srgb = ColorCore::global().linear_srgb_profile();
    if let Ok(t) = prof.create_transform_f32(
        Layout::Rgb,
        linear_srgb,
        Layout::Rgb,
        rgb_transform_options(true),
    ) {
        let corners = [1.0f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let mut out = [0.0f32; 9];
        if t.transform(&corners, &mut out).is_ok() {
            return out.iter().any(|&v| v.is_finite() && (v < -0.02 || v > 1.02));
        }
    }
    false
}

enum CachedRgbIccTransform {
    WideOklch(Arc<dyn TransformExecutor<f32> + Send + Sync>),
    DirectSrgb8(Arc<Transform8BitExecutor>),
    Invalid,
}

struct RgbIccTransformCache {
    order: VecDeque<([u8; 32], Arc<CachedRgbIccTransform>)>,
}

fn rgb_icc_transform_cache() -> &'static Mutex<RgbIccTransformCache> {
    static CACHE: OnceLock<Mutex<RgbIccTransformCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(RgbIccTransformCache { order: VecDeque::with_capacity(64) }))
}

fn resolve_cached_rgb_icc_transform(icc_bytes: &[u8]) -> Arc<CachedRgbIccTransform> {
    let key = *blake3::hash(icc_bytes).as_bytes();
    {
        let mut cache = rgb_icc_transform_cache().lock();
        if let Some(pos) = cache.order.iter().position(|(k, _)| *k == key) {
            let entry = cache.order.remove(pos).unwrap();
            let val = Arc::clone(&entry.1);
            cache.order.push_back(entry);
            return val;
        }
    }
    let computed = Arc::new(build_rgb_icc_transform(icc_bytes));
    let mut cache = rgb_icc_transform_cache().lock();
    if let Some(pos) = cache.order.iter().position(|(k, _)| *k == key) {
        let entry = cache.order.remove(pos).unwrap();
        let val = Arc::clone(&entry.1);
        cache.order.push_back(entry);
        return val;
    }
    if cache.order.len() >= 64 {
        cache.order.pop_front();
    }
    cache.order.push_back((key, Arc::clone(&computed)));
    computed
}

fn build_rgb_icc_transform(icc_bytes: &[u8]) -> CachedRgbIccTransform {
    let Ok(src_prof) = ColorProfile::new_from_slice(icc_bytes) else {
        return CachedRgbIccTransform::Invalid;
    };
    if src_prof.color_space != DataColorSpace::Rgb {
        return CachedRgbIccTransform::Invalid;
    }
    let core = ColorCore::global();
    if src_prof.is_matrix_shaper() && is_wide_gamut_rgb_profile(&src_prof) {
        if let Ok(t) = src_prof.create_transform_f32(
            Layout::Rgb,
            core.linear_srgb_profile(),
            Layout::Rgb,
            rgb_transform_options(true),
        ) {
            return CachedRgbIccTransform::WideOklch(t);
        }
    }
    match src_prof.create_transform_8bit(
        Layout::Rgba,
        core.srgb_profile(),
        Layout::Rgba,
        rgb_transform_options(false),
    ) {
        Ok(t) => CachedRgbIccTransform::DirectSrgb8(t),
        Err(_) => CachedRgbIccTransform::Invalid,
    }
}

/// 原地将非预乘 RGBA8 像素从内嵌 RGB ICC 转换至 `8-bit sRGB`（64 项内容哈希 LRU 缓存 `moxcms` 变换，原生 sRGB 恒等直通，广色域启用 OkLCh 软膝收敛）。
///
/// 返回 `true` 表示确实执行了色彩变换，`false` 表示恒等跳过或非 RGB ICC。
pub fn convert_rgba8_icc_to_srgb8_inplace(rgba: &mut [u8], icc_bytes: &[u8]) -> bool {
    if icc_bytes.is_empty()
        || rgba.is_empty()
        || rgba.len() % 4 != 0
        || ColorCore::is_identity_srgb_icc(icc_bytes)
    {
        return false;
    }
    match resolve_cached_rgb_icc_transform(icc_bytes).as_ref() {
        CachedRgbIccTransform::WideOklch(t) => convert_wide_rgb8_via_oklch_exec_inplace(t.as_ref(), rgba),
        CachedRgbIccTransform::DirectSrgb8(t) => apply_rgba8_executor_inplace(t, rgba),
        CachedRgbIccTransform::Invalid => false,
    }
}

/// 将广色域非预乘 RGBA8 通过已缓存的 `moxcms` 线性 sRGB 扩展域变换 + OkLCh 保色相彩度软膝收敛为 `sRGB8`。
fn convert_wide_rgb8_via_oklch_exec_inplace(
    transform: &(dyn TransformExecutor<f32> + Send + Sync),
    rgba: &mut [u8],
) -> bool {

    let n = rgba.len() / 4;
    let process_chunk = |chunk: &mut [u8], src_f32: &mut Vec<f32>, dst_f32: &mut Vec<f32>| -> Result<(), ()> {
        let count = chunk.len() / 4;
        src_f32.clear();
        src_f32.reserve(count * 3);
        for px in chunk.chunks_exact(4) {
            src_f32.push(f32::from(px[0]) / 255.0);
            src_f32.push(f32::from(px[1]) / 255.0);
            src_f32.push(f32::from(px[2]) / 255.0);
        }
        dst_f32.resize(count * 3, 0.0);
        transform.transform(src_f32, dst_f32).map_err(|_| ())?;
        for (px, lin) in chunk.chunks_exact_mut(4).zip(dst_f32.chunks_exact(3)) {
            let compressed = oklch_soft_gamut_compress_srgb([lin[0], lin[1], lin[2]]);
            px[0] = (linear_to_srgb(compressed[0]) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[1] = (linear_to_srgb(compressed[1]) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[2] = (linear_to_srgb(compressed[2]) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        Ok(())
    };

    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .try_for_each_init(
                || (Vec::with_capacity(CHUNK_PX * 3), Vec::with_capacity(CHUNK_PX * 3)),
                |(s, d), chunk| process_chunk(chunk, s, d),
            )
            .is_ok()
    } else {
        let (mut s, mut d) = (Vec::with_capacity(n * 3), Vec::with_capacity(n * 3));
        process_chunk(rgba, &mut s, &mut d).is_ok()
    }
}

/// OkLCh 锁定色相 `h` 与亮度 `L` 的 sRGB 彩度软膝压缩（仅对超 `[0, 1]` 广色域像素生效，sRGB 内像素零改动）。
#[inline]
pub fn oklch_soft_gamut_compress_srgb(linear_rgb: [f32; 3]) -> [f32; 3] {
    if linear_rgb[0] >= 0.0
        && linear_rgb[1] >= 0.0
        && linear_rgb[2] >= 0.0
        && linear_rgb[0] <= 1.0
        && linear_rgb[1] <= 1.0
        && linear_rgb[2] <= 1.0
    {
        return linear_rgb;
    }

    let oklab = Oklab::from_linear_rgb(Rgb::new(linear_rgb[0], linear_rgb[1], linear_rgb[2]));
    let l = oklab.l.clamp(0.0, 1.0);
    if l <= 1e-5 {
        return [0.0; 3];
    }
    if l >= 1.0 - 1e-5 {
        return [1.0; 3];
    }
    let c = oklab.a.hypot(oklab.b);
    if c <= 1e-5 {
        return [linear_rgb[0].clamp(0.0, 1.0), linear_rgb[1].clamp(0.0, 1.0), linear_rgb[2].clamp(0.0, 1.0)];
    }
    // 预计算单位色相向量 (cos_h, sin_h) = (a/c, b/c)，消除二分循环内 8 次 sin/cos/atan2 超越函数调用
    let inv_c = 1.0 / c;
    let (cos_h, sin_h) = (oklab.a * inv_c, oklab.b * inv_c);

    // 7 步二分查找当前 (L, h) 在 sRGB 立方体边界上的最大合法彩度 c_max（精度 < 1/128）
    let (mut lo, mut hi) = (0.0f32, c);
    for _ in 0..7 {
        let mid = 0.5 * (lo + hi);
        let t = Oklab::new(l, mid * cos_h, mid * sin_h).to_linear_rgb();
        let in_gamut = (-1e-4..=1.0001).contains(&t.r)
            && (-1e-4..=1.0001).contains(&t.g)
            && (-1e-4..=1.0001).contains(&t.b);
        if in_gamut { lo = mid; } else { hi = mid; }
    }

    // 软膝滚降（knee = 0.85 * c_max），保留高饱和霓虹过渡层次而非一刀切平
    let c_max = lo;
    let knee = c_max * 0.85;
    let span = (c_max - knee).max(1e-5);
    let mapped_c = if c <= knee {
        c
    } else {
        knee + span * ((c - knee) / span).tanh()
    };
    let final_c = mapped_c.min(c_max);
    let out = Oklab::new(l, final_c * cos_h, final_c * sin_h).to_linear_rgb();
    [out.r.clamp(0.0, 1.0), out.g.clamp(0.0, 1.0), out.b.clamp(0.0, 1.0)]
}

/// 确定性 1 LSB 三角概率分布抖动（TPDF），消除浮点 HDR 压入 8-bit 时的天空/暗部色带（严格保纯黑 0 与纯白 255）。
#[inline]
pub fn tpdf_dither_u8(val_0_to_1: f32, seed: usize) -> u8 {
    if val_0_to_1 <= 0.0 {
        return 0;
    }
    if val_0_to_1 >= 1.0 {
        return 255;
    }
    let h1 = mix_u32(seed as u32);
    let h2 = mix_u32(h1 ^ 0x9E37_79B9);
    // 两个均匀分布相减得到 [-1.0, +1.0] 三角分布（均值 0，幅度 ±0.5 LSB）
    let u1 = (h1 >> 8) as f32 * (1.0 / 16_777_216.0);
    let u2 = (h2 >> 8) as f32 * (1.0 / 16_777_216.0);
    let tpdf = (u1 - u2) * 0.5;
    (val_0_to_1 * 255.0 + tpdf + 0.5).clamp(0.0, 255.0) as u8
}

#[inline]
fn mix_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^ (x >> 16)
}

fn apply_rgba8_executor_inplace(transform: &Arc<Transform8BitExecutor>, rgba: &mut [u8]) -> bool {
    let n = rgba.len() / 4;
    let run = |chunk: &mut [u8], tmp: &mut Vec<u8>| -> Result<(), ()> {
        tmp.resize(chunk.len(), 0);
        transform.transform(chunk, tmp).map_err(|_| ())?;
        // 显式保留原始直通 Alpha 通道（不受目标 profile 影响）
        for (dst, src) in chunk.chunks_exact_mut(4).zip(tmp.chunks_exact(4)) {
            dst[0] = src[0];
            dst[1] = src[1];
            dst[2] = src[2];
        }
        Ok(())
    };
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4)
            .try_for_each_init(|| Vec::with_capacity(CHUNK_PX * 4), |tmp, chunk| run(chunk, tmp))
            .is_ok()
    } else {
        let mut tmp = Vec::with_capacity(rgba.len());
        run(rgba, &mut tmp).is_ok()
    }
}

/// 将交错 8-bit 正向油墨 CMYK（0=白/0% 油墨, 255=100% 油墨）转换为 `sRGB RGBA8`。
pub fn convert_cmyk8_to_srgb8(
    cmyk: &[u8],
    alpha: Option<&[u8]>,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    if cmyk.len() % 4 != 0 {
        return Err("CMYK8 缓冲长度不是 4 的倍数".into());
    }
    let n = cmyk.len() / 4;
    let core = ColorCore::global();
    let transform = core.resolve_cmyk8_to_srgb_transform(embedded_icc)?;
    try_run_cmyk_transform_8bit(&transform, cmyk, n, |i| {
        alpha.and_then(|a| a.get(i).copied()).unwrap_or(255)
    })
}

/// 将交错 16-bit 正向油墨 CMYK（本机字节序 `u16`，0=0% 油墨, 65535=100% 油墨）转换为 `sRGB RGBA8`。
pub fn convert_cmyk16_to_srgb8(
    cmyk16: &[u16],
    alpha: Option<&[u8]>,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    if cmyk16.len() % 4 != 0 {
        return Err("CMYK16 缓冲长度不是 4 的倍数".into());
    }
    let n = cmyk16.len() / 4;
    let core = ColorCore::global();
    let transform = core.resolve_cmyk16_to_srgb_transform(embedded_icc)?;
    try_run_cmyk_transform_16bit(&transform, cmyk16, n, |i| {
        alpha.and_then(|a| a.get(i).copied()).unwrap_or(255)
    })
}

fn try_run_cmyk_transform_8bit(
    transform: &Arc<Transform8BitExecutor>,
    cmyk: &[u8],
    pixel_count: usize,
    alpha_at: impl Fn(usize) -> u8 + Sync,
) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; pixel_count * 4];
    let run_chunk = |start: usize, src_chunk: &[u8], dst_chunk: &mut [u8], rgb_tmp: &mut Vec<u8>| -> Result<(), String> {
        let count = dst_chunk.len() / 4;
        rgb_tmp.resize(count * 3, 0);
        transform
            .transform(src_chunk, rgb_tmp)
            .map_err(|e| format!("CMYK8→sRGB 色彩变换失败: {e:?}"))?;
        for (i, (px, rgb)) in dst_chunk
            .chunks_exact_mut(4)
            .zip(rgb_tmp.chunks_exact(3))
            .enumerate()
        {
            px[0] = rgb[0];
            px[1] = rgb[1];
            px[2] = rgb[2];
            px[3] = alpha_at(start + i);
        }
        Ok(())
    };
    if pixel_count >= PAR_PIXEL_THRESHOLD {
        out.par_chunks_mut(CHUNK_PX * 4)
            .zip(cmyk.par_chunks(CHUNK_PX * 4))
            .enumerate()
            .try_for_each_init(
                || Vec::with_capacity(CHUNK_PX * 3),
                |tmp, (ci, (dst, src))| run_chunk(ci * CHUNK_PX, src, dst, tmp),
            )?;
    } else {
        let mut tmp = Vec::with_capacity(pixel_count * 3);
        run_chunk(0, cmyk, &mut out, &mut tmp)?;
    }
    Ok(out)
}

fn try_run_cmyk_transform_16bit(
    transform: &Arc<Transform16BitExecutor>,
    cmyk16: &[u16],
    pixel_count: usize,
    alpha_at: impl Fn(usize) -> u8 + Sync,
) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; pixel_count * 4];
    let run_chunk = |start: usize, src_chunk: &[u16], dst_chunk: &mut [u8], rgb16_tmp: &mut Vec<u16>| -> Result<(), String> {
        let count = dst_chunk.len() / 4;
        rgb16_tmp.resize(count * 3, 0);
        transform
            .transform(src_chunk, rgb16_tmp)
            .map_err(|e| format!("CMYK16→sRGB 色彩变换失败: {e:?}"))?;
        for (i, (px, rgb)) in dst_chunk
            .chunks_exact_mut(4)
            .zip(rgb16_tmp.chunks_exact(3))
            .enumerate()
        {
            px[0] = ((u32::from(rgb[0]) * 255 + 32_768) / 65_535) as u8;
            px[1] = ((u32::from(rgb[1]) * 255 + 32_768) / 65_535) as u8;
            px[2] = ((u32::from(rgb[2]) * 255 + 32_768) / 65_535) as u8;
            px[3] = alpha_at(start + i);
        }
        Ok(())
    };
    if pixel_count >= PAR_PIXEL_THRESHOLD {
        out.par_chunks_mut(CHUNK_PX * 4)
            .zip(cmyk16.par_chunks(CHUNK_PX * 4))
            .enumerate()
            .try_for_each_init(
                || Vec::with_capacity(CHUNK_PX * 3),
                |tmp, (ci, (dst, src))| run_chunk(ci * CHUNK_PX, src, dst, tmp),
            )?;
    } else {
        let mut tmp = Vec::with_capacity(pixel_count * 3);
        run_chunk(0, cmyk16, &mut out, &mut tmp)?;
    }
    Ok(out)
}

/// 将 16-bit 交错 RGB（本机字节序 `u16`）经内嵌 ICC 转 `sRGB RGBA8`（sRGB 恒等或无 ICC 直接量化）。
pub fn convert_rgb16_to_srgb8(
    rgb16: &[u16],
    pixel_count: usize,
    embedded_icc: Option<&[u8]>,
    alpha_at: impl Fn(usize) -> u8 + Sync,
) -> Result<Vec<u8>, String> {
    let custom_t = embedded_icc
        .filter(|b| !b.is_empty() && !ColorCore::is_identity_srgb_icc(b))
        .and_then(|b| ColorProfile::new_from_slice(b).ok())
        .filter(|p| p.color_space == DataColorSpace::Rgb)
        .and_then(|p| {
            p.create_transform_16bit(
                Layout::Rgb,
                ColorCore::global().srgb_profile(),
                Layout::Rgb,
                rgb_transform_options(false),
            )
            .ok()
        });

    let mut out = vec![0u8; pixel_count * 4];
    if let Some(transform) = custom_t {
        let run = |start: usize, src: &[u16], dst: &mut [u8], tmp: &mut Vec<u16>| -> Result<(), String> {
            let count = dst.len() / 4;
            tmp.resize(count * 3, 0);
            transform
                .transform(src, tmp)
                .map_err(|e| format!("RGB16→sRGB 色彩变换失败: {e:?}"))?;
            for (i, (px, rgb)) in dst.chunks_exact_mut(4).zip(tmp.chunks_exact(3)).enumerate() {
                px[0] = ((u32::from(rgb[0]) * 255 + 32_768) / 65_535) as u8;
                px[1] = ((u32::from(rgb[1]) * 255 + 32_768) / 65_535) as u8;
                px[2] = ((u32::from(rgb[2]) * 255 + 32_768) / 65_535) as u8;
                px[3] = alpha_at(start + i);
            }
            Ok(())
        };
        if pixel_count >= PAR_PIXEL_THRESHOLD {
            out.par_chunks_mut(CHUNK_PX * 4)
                .zip(rgb16.par_chunks(CHUNK_PX * 3))
                .enumerate()
                .try_for_each_init(
                    || Vec::with_capacity(CHUNK_PX * 3),
                    |tmp, (ci, (dst, src))| run(ci * CHUNK_PX, src, dst, tmp),
                )?;
        } else {
            let mut tmp = Vec::with_capacity(pixel_count * 3);
            run(0, rgb16, &mut out, &mut tmp)?;
        }
    } else if pixel_count >= PAR_PIXEL_THRESHOLD {
        out.par_chunks_mut(CHUNK_PX * 4)
            .zip(rgb16.par_chunks(CHUNK_PX * 3))
            .enumerate()
            .for_each(|(ci, (dst_chunk, src_chunk))| {
                let base_i = ci * CHUNK_PX;
                for (li, (px, rgb)) in dst_chunk.chunks_exact_mut(4).zip(src_chunk.chunks_exact(3)).enumerate() {
                    px[0] = ((u32::from(rgb[0]) * 255 + 32_768) / 65_535) as u8;
                    px[1] = ((u32::from(rgb[1]) * 255 + 32_768) / 65_535) as u8;
                    px[2] = ((u32::from(rgb[2]) * 255 + 32_768) / 65_535) as u8;
                    px[3] = alpha_at(base_i + li);
                }
            });
    } else {
        for (i, (px, rgb)) in out.chunks_exact_mut(4).zip(rgb16.chunks_exact(3)).enumerate() {
            px[0] = ((u32::from(rgb[0]) * 255 + 32_768) / 65_535) as u8;
            px[1] = ((u32::from(rgb[1]) * 255 + 32_768) / 65_535) as u8;
            px[2] = ((u32::from(rgb[2]) * 255 + 32_768) / 65_535) as u8;
            px[3] = alpha_at(i);
        }
    }
    Ok(out)
}
