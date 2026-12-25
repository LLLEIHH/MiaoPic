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

/// 矩阵型广色域 RGB ICC 的精确可分离线性 sRGB 查找表（`base + col_r[r] + col_g[g] + col_b[b]`，仅 ~9 KB）。
/// 规避逐像素 `moxcms` f32 变换与堆缓冲分配，对色域内像素零误差直通，对超色域像素配合 OkLCh 2D 边界表软膝压缩。
struct MatrixShaperLinearSrgb {
    base: [f32; 3],
    col_r: [[f32; 3]; 256],
    col_g: [[f32; 3]; 256],
    col_b: [[f32; 3]; 256],
}

impl MatrixShaperLinearSrgb {
    fn build(transform: &(dyn TransformExecutor<f32> + Send + Sync)) -> Option<Self> {
        // 批量提交 256×3 轴采样点 + 1 个中灰 (0.5, 0.5, 0.5) 线性可分自检点（单次 moxcms 调用）
        let mut src = Vec::with_capacity((256 * 3 + 1) * 3);
        for i in 0..256u32 {
            let v = (i as f32) / 255.0;
            src.extend_from_slice(&[v, 0.0, 0.0]);
        }
        for i in 0..256u32 {
            let v = (i as f32) / 255.0;
            src.extend_from_slice(&[0.0, v, 0.0]);
        }
        for i in 0..256u32 {
            let v = (i as f32) / 255.0;
            src.extend_from_slice(&[0.0, 0.0, v]);
        }
        let mid_v = 128.0 / 255.0;
        src.extend_from_slice(&[mid_v, mid_v, mid_v]);

        let mut out = vec![0.0f32; src.len()];
        transform.transform(&src, &mut out).ok()?;

        let base = [out[0], out[1], out[2]];
        let mut col_r = [[0.0f32; 3]; 256];
        let mut col_g = [[0.0f32; 3]; 256];
        let mut col_b = [[0.0f32; 3]; 256];
        for i in 0..256 {
            let ro = i * 3;
            let go = (256 + i) * 3;
            let bo = (512 + i) * 3;
            col_r[i] = [out[ro] - base[0], out[ro + 1] - base[1], out[ro + 2] - base[2]];
            col_g[i] = [out[go] - base[0], out[go + 1] - base[1], out[go + 2] - base[2]];
            col_b[i] = [out[bo] - base[0], out[bo + 1] - base[1], out[bo + 2] - base[2]];
        }

        // 防御性校验：验证中灰点严格满足可加性（排除罕见非纯矩阵/带三维耦合的异常 ICC）
        let check_off = 768 * 3;
        let pred = [
            base[0] + col_r[128][0] + col_g[128][0] + col_b[128][0],
            base[1] + col_r[128][1] + col_g[128][1] + col_b[128][1],
            base[2] + col_r[128][2] + col_g[128][2] + col_b[128][2],
        ];
        for (&p, &actual) in pred.iter().zip(&out[check_off..check_off + 3]) {
            if !p.is_finite() || (p - actual).abs() > 1e-4 {
                return None;
            }
        }
        Some(Self { base, col_r, col_g, col_b })
    }

    #[inline]
    fn to_linear_srgb(&self, r: u8, g: u8, b: u8) -> [f32; 3] {
        let cr = self.col_r[usize::from(r)];
        let cg = self.col_g[usize::from(g)];
        let cb = self.col_b[usize::from(b)];
        [
            self.base[0] + cr[0] + cg[0] + cb[0],
            self.base[1] + cr[1] + cg[1] + cb[1],
            self.base[2] + cr[2] + cg[2] + cb[2],
        ]
    }
}

enum CachedRgbIccTransform {
    WideMatrixOklch(Arc<MatrixShaperLinearSrgb>),
    WideExecOklch(Arc<dyn TransformExecutor<f32> + Send + Sync>),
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
            if let Some(mat) = MatrixShaperLinearSrgb::build(t.as_ref()) {
                return CachedRgbIccTransform::WideMatrixOklch(Arc::new(mat));
            }
            return CachedRgbIccTransform::WideExecOklch(t);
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

/// 原地将非预乘 RGBA8 像素从内嵌 RGB ICC 转换至 `8-bit sRGB`（64 项内容哈希 LRU 缓存，原生 sRGB 恒等直通，广色域走 9 KB 可分离矩阵表 + OkLCh 2D 边界表软膝收敛）。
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
        CachedRgbIccTransform::WideMatrixOklch(mat) => apply_wide_matrix_oklch_inplace(mat, rgba),
        CachedRgbIccTransform::WideExecOklch(t) => convert_wide_rgb8_via_oklch_exec_inplace(t.as_ref(), rgba),
        CachedRgbIccTransform::DirectSrgb8(t) => apply_rgba8_executor_inplace(t, rgba),
        CachedRgbIccTransform::Invalid => false,
    }
}

/// 零堆分配广色域矩阵查表 + OkLCh 软膝压缩（色域内像素零误差直通 4096 项 `linear_to_srgb` LUT，严格保留直通 Alpha）。
fn apply_wide_matrix_oklch_inplace(mat: &MatrixShaperLinearSrgb, rgba: &mut [u8]) -> bool {
    let n = rgba.len() / 4;
    let map_chunk = |chunk: &mut [u8]| {
        for px in chunk.chunks_exact_mut(4) {
            let lin = mat.to_linear_srgb(px[0], px[1], px[2]);
            let c = oklch_soft_gamut_compress_srgb(lin);
            px[0] = (linear_to_srgb(c[0]) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[1] = (linear_to_srgb(c[1]) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[2] = (linear_to_srgb(c[2]) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    };
    if n >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_mut(CHUNK_PX * 4).for_each(map_chunk);
    } else {
        map_chunk(rgba);
    }
    true
}

/// 回退/基准路径：逐像素通过 `moxcms` 线性 sRGB 扩展域变换 + OkLCh 软膝收敛为 `sRGB8`。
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

const OKLCH_CMAX_L_GRID: usize = 65;
const OKLCH_CMAX_H_GRID: usize = 256;
const OKLCH_CMAX_LEN: usize = OKLCH_CMAX_L_GRID * OKLCH_CMAX_H_GRID;

#[inline]
fn oklab_srgb_gamut_margin(l: f32, a: f32, b: f32) -> f32 {
    let t = Oklab::new(l, a, b).to_linear_rgb();
    t.r.min(t.g)
        .min(t.b)
        .min(1.0 - t.r)
        .min(1.0 - t.g)
        .min(1.0 - t.b)
}

fn compute_srgb_cmax_exact(l: f32, cos_h: f32, sin_h: f32) -> f32 {
    if l <= 1e-5 || l >= 1.0 - 1e-5 {
        return 0.0;
    }
    let (mut lo, mut hi) = (0.0f32, 0.42f32);
    for _ in 0..18 {
        let mid = 0.5 * (lo + hi);
        if oklab_srgb_gamut_margin(l, mid * cos_h, mid * sin_h) >= 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// 全局共享 sRGB OkLCh 色域边界 `c_max(L, h)` 2D 查表（65×256 ≈ 66 KB，一次构建供全进程 SDR/HDR 复用）。
fn srgb_cmax_2d_lut() -> &'static [f32; OKLCH_CMAX_LEN] {
    static LUT: OnceLock<Box<[f32; OKLCH_CMAX_LEN]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = Vec::with_capacity(OKLCH_CMAX_LEN);
        for li in 0..OKLCH_CMAX_L_GRID {
            let l = (li as f32) / ((OKLCH_CMAX_L_GRID - 1) as f32);
            for hi in 0..OKLCH_CMAX_H_GRID {
                let angle = (hi as f32) * (std::f32::consts::TAU / (OKLCH_CMAX_H_GRID as f32));
                table.push(compute_srgb_cmax_exact(l, angle.cos(), angle.sin()));
            }
        }
        table.into_boxed_slice().try_into().expect("OKLCH_CMAX_LEN entries")
    })
}

#[inline]
fn lookup_srgb_cmax_2d(l: f32, cos_h: f32, sin_h: f32) -> f32 {
    let lut = srgb_cmax_2d_lut();
    let lf = l.clamp(0.0, 1.0) * ((OKLCH_CMAX_L_GRID - 1) as f32);
    let l0 = (lf as usize).min(OKLCH_CMAX_L_GRID - 2);
    let dl = lf - (l0 as f32);

    let h_norm = (sin_h.atan2(cos_h) * (1.0 / std::f32::consts::TAU)).rem_euclid(1.0);
    let hf = h_norm * (OKLCH_CMAX_H_GRID as f32);
    let h0 = (hf as usize) % OKLCH_CMAX_H_GRID;
    let h1 = (h0 + 1) % OKLCH_CMAX_H_GRID;
    let dh = hf - (hf.floor());

    let r0 = l0 * OKLCH_CMAX_H_GRID;
    let r1 = (l0 + 1) * OKLCH_CMAX_H_GRID;
    let v00 = lut[r0 + h0];
    let v01 = lut[r0 + h1];
    let v10 = lut[r1 + h0];
    let v11 = lut[r1 + h1];
    let top = v00 + (v01 - v00) * dh;
    let bot = v10 + (v11 - v10) * dh;
    top + (bot - top) * dl
}

/// OkLCh 锁定色相 `h` 与亮度 `L` 的 sRGB 彩度软膝压缩（仅对超 `[0, 1]` 广色域像素生效，sRGB 内像素零改动；
/// 吸收 `[-1e-4, 1.0002]` 的 `s15Fixed16` ICC 矩阵/浮点融合舍入容差，避免白/黄边界误触发软膝跳变）。
#[inline]
pub fn oklch_soft_gamut_compress_srgb(linear_rgb: [f32; 3]) -> [f32; 3] {
    if linear_rgb[0] >= -1e-4
        && linear_rgb[1] >= -1e-4
        && linear_rgb[2] >= -1e-4
        && linear_rgb[0] <= 1.0002
        && linear_rgb[1] <= 1.0002
        && linear_rgb[2] <= 1.0002
    {
        return [
            linear_rgb[0].clamp(0.0, 1.0),
            linear_rgb[1].clamp(0.0, 1.0),
            linear_rgb[2].clamp(0.0, 1.0),
        ];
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
    let inv_c = 1.0 / c;
    let (cos_h, sin_h) = (oklab.a * inv_c, oklab.b * inv_c);

    // 2D c_max(L, h) 查表定位初值 + Illinois 割线收敛（典型 3–4 步即达 <=2e-5 ≈ 0.06 LSB，消除单侧停滞与边界跳变）
    let c_est = lookup_srgb_cmax_2d(l, cos_h, sin_h);
    let mut lo = (c_est - 0.012).clamp(0.0, c);
    let mut hi = (c_est + 0.012).min(c);
    let mut f_lo = oklab_srgb_gamut_margin(l, lo * cos_h, lo * sin_h);
    let mut f_hi = oklab_srgb_gamut_margin(l, hi * cos_h, hi * sin_h);
    if f_lo < 0.0 {
        hi = lo;
        f_hi = f_lo;
        lo = 0.0;
        f_lo = oklab_srgb_gamut_margin(l, 0.0, 0.0);
    } else if f_hi >= 0.0 && hi < c {
        lo = hi;
        f_lo = f_hi;
        hi = c;
        f_hi = oklab_srgb_gamut_margin(l, c * cos_h, c * sin_h);
    }
    if f_hi < 0.0 {
        let mut last_side: i8 = 0;
        for _ in 0..12 {
            if hi - lo <= 2e-5 {
                break;
            }
            let denom = f_lo - f_hi;
            let t = if denom > 1e-9 { (f_lo / denom).clamp(0.05, 0.95) } else { 0.5 };
            let mid = lo + (hi - lo) * t;
            let f_mid = oklab_srgb_gamut_margin(l, mid * cos_h, mid * sin_h);
            if f_mid >= 0.0 {
                lo = mid;
                f_lo = f_mid;
                if last_side == -1 {
                    f_hi *= 0.5;
                }
                last_side = -1;
            } else {
                hi = mid;
                f_hi = f_mid;
                if last_side == 1 {
                    f_lo *= 0.5;
                }
                last_side = 1;
            }
        }
    } else {
        lo = hi;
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

fn resolve_cached_rgb16_to_srgb_transform(icc_bytes: &[u8]) -> Option<Arc<Transform16BitExecutor>> {
    type Rgb16Cache = Mutex<VecDeque<([u8; 32], Option<Arc<Transform16BitExecutor>>)>>;
    static CACHE: OnceLock<Rgb16Cache> = OnceLock::new();
    let key = *blake3::hash(icc_bytes).as_bytes();
    let cache = CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(32)));
    {
        let mut guard = cache.lock();
        if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
            let entry = guard.remove(pos).unwrap();
            let val = entry.1.clone();
            guard.push_back(entry);
            return val;
        }
    }
    let built = ColorProfile::new_from_slice(icc_bytes)
        .ok()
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
    let mut guard = cache.lock();
    if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
        let entry = guard.remove(pos).unwrap();
        let val = entry.1.clone();
        guard.push_back(entry);
        return val;
    }
    if guard.len() >= 32 {
        guard.pop_front();
    }
    guard.push_back((key, built.clone()));
    built
}

/// 将 16-bit 交错 RGB（本机字节序 `u16`）经内嵌 ICC（LRU 缓存）转 `sRGB RGBA8`（sRGB 恒等或无 ICC 直接量化）。
pub fn convert_rgb16_to_srgb8(
    rgb16: &[u16],
    pixel_count: usize,
    embedded_icc: Option<&[u8]>,
    alpha_at: impl Fn(usize) -> u8 + Sync,
) -> Result<Vec<u8>, String> {
    let custom_t = embedded_icc
        .filter(|b| !b.is_empty() && !ColorCore::is_identity_srgb_icc(b))
        .and_then(resolve_cached_rgb16_to_srgb_transform);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_matrix_oklch_and_cmax_2d_lut_match_exact_within_1_lsb() {
        let core = ColorCore::global();
        for (name, prof) in [
            ("Display P3", ColorProfile::new_display_p3()),
            ("Adobe RGB", ColorProfile::new_adobe_rgb()),
        ] {
            let icc = prof.encode().expect("encode wide ICC");
            let parsed = ColorProfile::new_from_slice(&icc).expect("parse encoded wide ICC");
            let t = parsed
                .create_transform_f32(
                    Layout::Rgb,
                    core.linear_srgb_profile(),
                    Layout::Rgb,
                    rgb_transform_options(true),
                )
                .expect("create linear srgb transform");

            // 覆盖 18×18×18 = 5832 个均匀色样（含黑/白/中性灰/零穿越边界/高饱和超色域边缘）
            let mut exact = Vec::with_capacity(18 * 18 * 18 * 4);
            for ri in 0..18u32 {
                let r = ((ri * 255) / 17) as u8;
                for gi in 0..18u32 {
                    let g = ((gi * 255) / 17) as u8;
                    for bi in 0..18u32 {
                        let b = ((bi * 255) / 17) as u8;
                        exact.extend_from_slice(&[r, g, b, 200]);
                    }
                }
            }
            let mut fast_out = exact.clone();
            let mut max_diff = 0i16;
            let mut worst = ([0u8; 3], [0u8; 3], [0u8; 3]);
            let src_copy = exact.clone();
            assert!(convert_wide_rgb8_via_oklch_exec_inplace(t.as_ref(), &mut exact));
            assert!(convert_rgba8_icc_to_srgb8_inplace(&mut fast_out, &icc));
            let variant = match resolve_cached_rgb_icc_transform(&icc).as_ref() {
                CachedRgbIccTransform::WideMatrixOklch(_) => "WideMatrixOklch",
                CachedRgbIccTransform::WideExecOklch(_) => "WideExecOklch",
                CachedRgbIccTransform::DirectSrgb8(_) => "DirectSrgb8",
                CachedRgbIccTransform::Invalid => "Invalid",
            };
            assert_eq!(variant, "WideMatrixOklch", "{name} 应命中 9KB 可分离矩阵快路径");

            for ((s, e), f) in src_copy.chunks_exact(4).zip(exact.chunks_exact(4)).zip(fast_out.chunks_exact(4)) {
                assert_eq!(f[3], 200, "{name} 必须严格保留 Alpha");
                for c in 0..3 {
                    let d = (i16::from(e[c]) - i16::from(f[c])).abs();
                    if d > max_diff {
                        max_diff = d;
                        worst = ([s[0], s[1], s[2]], [e[0], e[1], e[2]], [f[0], f[1], f[2]]);
                    }
                }
            }
            assert!(
                max_diff <= 1,
                "{name} ({variant}) 9KB 矩阵表 + 2D OkLCh LUT 与精确 moxcms 路径最大偏差超过 1/255: max_diff={max_diff}, worst src={:?} exact={:?} fast={:?}",
                worst.0, worst.1, worst.2
            );
        }

        // 同时验证 2D c_max(L, h) 查表 + 3 步微调相对 16 步精确二分在全超色域采样上最大误差 <= 1/255
        let exact_oklch_16 = |lin: [f32; 3]| -> [u8; 3] {
            let oklab = Oklab::from_linear_rgb(Rgb::new(lin[0], lin[1], lin[2]));
            let l = oklab.l.clamp(0.0, 1.0);
            let c = oklab.a.hypot(oklab.b);
            let (cos_h, sin_h) = (oklab.a / c, oklab.b / c);
            let c_max = compute_srgb_cmax_exact(l, cos_h, sin_h);
            let knee = c_max * 0.85;
            let span = (c_max - knee).max(1e-5);
            let mapped_c = if c <= knee { c } else { knee + span * ((c - knee) / span).tanh() };
            let out = Oklab::new(l, mapped_c.min(c_max) * cos_h, mapped_c.min(c_max) * sin_h).to_linear_rgb();
            [
                (linear_to_srgb(out.r.clamp(0.0, 1.0)) * 255.0).round() as u8,
                (linear_to_srgb(out.g.clamp(0.0, 1.0)) * 255.0).round() as u8,
                (linear_to_srgb(out.b.clamp(0.0, 1.0)) * 255.0).round() as u8,
            ]
        };
        let mut max_cmax_diff = 0i16;
        for lin in [
            [1.225, -0.042, -0.020],  // Display P3 纯红
            [-0.225, 1.042, -0.079],  // Display P3 纯绿
            [0.0, -0.04, 1.098],      // Display P3 纯蓝
            [-0.51, 1.04, -0.08],     // Adobe RGB 纯绿
            [1.35, 0.85, -0.15],      // 超色域高饱和黄
            [-0.30, 0.95, 1.08],      // 超色域高饱和青
            [1.15, -0.25, 1.05],      // 超色域高饱和品红
        ] {
            let ref_px = exact_oklch_16(lin);
            let got = oklch_soft_gamut_compress_srgb(lin);
            let got_px = [
                (linear_to_srgb(got[0]) * 255.0).round() as u8,
                (linear_to_srgb(got[1]) * 255.0).round() as u8,
                (linear_to_srgb(got[2]) * 255.0).round() as u8,
            ];
            for (&r, &g) in ref_px.iter().zip(&got_px) {
                max_cmax_diff = max_cmax_diff.max((i16::from(r) - i16::from(g)).abs());
            }
        }
        assert!(
            max_cmax_diff <= 1,
            "2D c_max LUT + 微调与 16 步精确二分偏差超过 1/255: max_cmax_diff={max_cmax_diff}"
        );
    }
}
