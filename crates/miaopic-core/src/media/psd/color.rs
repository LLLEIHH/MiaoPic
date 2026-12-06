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

use super::header::PsdMode;
use super::icc;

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

    // 各模式的分派：先得到 RGB8 缓冲
    let rgb8 = match (mode, depth) {
        (PsdMode::Rgb, 8) => rgb_from_planes_8(&planes[0], &planes[1], &planes[2], pixel_count, embedded_icc)?,
        (PsdMode::Rgb, 16) => rgb_from_planes_16(&planes[0], &planes[1], &planes[2], pixel_count, embedded_icc)?,
        (PsdMode::Cmyk, 8) => cmyk_to_rgb_8(&planes[0], &planes[1], &planes[2], &planes[3], pixel_count, embedded_icc)?,
        (PsdMode::Cmyk, 16) => cmyk_to_rgb_16(&planes[0], &planes[1], &planes[2], &planes[3], pixel_count, embedded_icc)?,
        (PsdMode::Grayscale, 8) => gray_to_rgb_8(&planes[0], pixel_count),
        (PsdMode::Grayscale, 16) => gray_to_rgb_16(&planes[0], pixel_count),
        (m, d) => {
            return Err(ColorError::Transform(format!(
                "未支持的组合：{m:?} + {d}-bit"
            )))
        }
    };

    // 合并为 RGBA8：Alpha 通道固定紧跟在颜色平面之后（planes[need]），
    // 不能取 planes.last()，否则含专色/额外通道的 PSD 会错拿专色蒙版当 Alpha。
    let mut rgba = vec![255u8; pixel_count * 4];
    let alpha_plane = if use_alpha { planes.get(need) } else { None };

    for i in 0..pixel_count {
        rgba[i * 4] = rgb8[i * 3];
        rgba[i * 4 + 1] = rgb8[i * 3 + 1];
        rgba[i * 4 + 2] = rgb8[i * 3 + 2];
        if let Some(ap) = alpha_plane {
            rgba[i * 4 + 3] = if bps == 2 { ap[i * 2] } else { ap[i] };
        }
    }

    Ok(rgba)
}

/// RGB 8-bit：交错 + 可选 ICC 转换。
fn rgb_from_planes_8(
    rp: &[u8],
    gp: &[u8],
    bp: &[u8],
    n: usize,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let mut rgb = vec![0u8; n * 3];
    for i in 0..n {
        rgb[i * 3] = rp[i];
        rgb[i * 3 + 1] = gp[i];
        rgb[i * 3 + 2] = bp[i];
    }

    // 仅当有内嵌 ICC 且不是 sRGB 时才转换（避免无谓的精度损失）
    if let Some(icc_bytes) = embedded_icc {
        if let Ok(in_prof) = Profile::new_icc(icc_bytes) {
            if in_prof.color_space() == lcms2::ColorSpaceSignature::RgbData {
                let srgb = Profile::new_srgb();
                let t = Transform::new(
                    &in_prof,
                    PixelFormat::RGB_8,
                    &srgb,
                    PixelFormat::RGB_8,
                    Intent::Perceptual,
                )
                .map_err(|e| ColorError::Transform(format!("RGB8 变换创建失败: {e:?}")))?;
                t.transform_in_place(&mut rgb);
            }
        }
    }
    Ok(rgb)
}

/// RGB 16-bit：大端转 lcms2 期望的字节序 → RGB8。
///
/// **关键**：PSD 的 16-bit 样本是 **Big-Endian**，而 `lcms2` 的 `RGB_16`
/// 像素格式按**本机字节序（小端）**解读。实测确认：
/// `[FF,00]` 被 lcms2 读成 255（几乎全黑），`[00,FF]` 读成 65280（几乎全白）。
/// 因此这里必须**交换高低字节**，否则整图会出现周期性锯齿。
fn rgb_from_planes_16(
    rp: &[u8],
    gp: &[u8],
    bp: &[u8],
    n: usize,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    // 16-bit 像素用 [u8; 6] 承载（3 通道 × 2 字节），按小端排布
    type Rgb16 = [u8; 6];
    let mut src: Vec<Rgb16> = Vec::with_capacity(n);

    let r_iter = rp.chunks_exact(2);
    let g_iter = gp.chunks_exact(2);
    let b_iter = bp.chunks_exact(2);

    for ((r, g), b) in r_iter.zip(g_iter).zip(b_iter).take(n) {
        // PSD 大端 [hi, lo] → lcms2 小端 [lo, hi]
        src.push([r[1], r[0], g[1], g[0], b[1], b[0]]);
    }

    let srgb = Profile::new_srgb();
    let in_prof = embedded_icc
        .and_then(|b| Profile::new_icc(b).ok())
        .filter(|p| p.color_space() == lcms2::ColorSpaceSignature::RgbData)
        .unwrap_or_else(Profile::new_srgb);

    let t = Transform::new(
        &in_prof,
        PixelFormat::RGB_16,
        &srgb,
        PixelFormat::RGB_8,
        Intent::Perceptual,
    )
    .map_err(|e| ColorError::Transform(format!("RGB16 变换创建失败: {e:?}")))?;

    let mut dst: Vec<[u8; 3]> = vec![[0u8; 3]; n];
    t.transform_pixels(&src, &mut dst);

    let mut rgb = vec![0u8; n * 3];
    for (i, px) in dst.iter().enumerate() {
        rgb[i * 3] = px[0];
        rgb[i * 3 + 1] = px[1];
        rgb[i * 3 + 2] = px[2];
    }
    Ok(rgb)
}

/// CMYK 8-bit → RGB8。**含 PSD 反相修正**，仅构建 1 次无缓存 `Sync` 变换并由 Rayon 多核共享并发执行。
fn cmyk_to_rgb_8(
    cp: &[u8],
    mp: &[u8],
    yp: &[u8],
    kp: &[u8],
    n: usize,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let icc_bytes = icc::pick_cmyk_icc(embedded_icc);
    let ctx = lcms2::ThreadContext::new();
    let in_prof = Profile::new_icc_context(&ctx, icc_bytes)
        .map_err(|e| ColorError::Transform(format!("CMYK profile 解析失败: {e:?}")))?;
    let srgb = Profile::new_srgb_context(&ctx);

    // `ThreadContext` + `Flags::NO_CACHE` 使 `lcms2::Transform` 原生实现 `Sync`（零 unsafe），
    // 全图仅建 1 次 3D CLUT（免除多核重复构建开销），随后跨核无锁并发转换。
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

    let mut rgb = vec![0u8; n * 3];
    if n >= 65_536 {
        const CHUNK_PX: usize = 16_384;
        rgb.par_chunks_mut(CHUNK_PX * 3)
            .enumerate()
            .for_each_init(
                || (vec![[0u8; 4]; CHUNK_PX], vec![[0u8; 3]; CHUNK_PX]),
                |(src_buf, dst_buf), (chunk_idx, dst_rgb)| {
                    let start = chunk_idx * CHUNK_PX;
                    let count = dst_rgb.len() / 3;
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
                    for (px, out_px) in dst_buf.iter().take(count).zip(dst_rgb.chunks_exact_mut(3)) {
                        out_px[0] = px[0];
                        out_px[1] = px[1];
                        out_px[2] = px[2];
                    }
                },
            );
        return Ok(rgb);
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
    for (i, px) in dst.iter().enumerate() {
        rgb[i * 3] = px[0];
        rgb[i * 3 + 1] = px[1];
        rgb[i * 3 + 2] = px[2];
    }
    Ok(rgb)
}

/// CMYK 16-bit → RGB8。含反相 + 大端转小端。
fn cmyk_to_rgb_16(
    cp: &[u8],
    mp: &[u8],
    yp: &[u8],
    kp: &[u8],
    n: usize,
    embedded_icc: Option<&[u8]>,
) -> Result<Vec<u8>, ColorError> {
    let icc_bytes = icc::pick_cmyk_icc(embedded_icc);
    let in_prof = Profile::new_icc(icc_bytes)
        .map_err(|e| ColorError::Transform(format!("CMYK profile 解析失败: {e:?}")))?;

    // 16-bit 每像素 8 字节（4 × 2）。lcms2 要求像素类型字节数与 PixelFormat 匹配，
    // 因此用 [u8;8] 承载。
    //
    // 两处转换同时进行：
    // 1. **反相**：PSD 的 CMYK 是反相存储（65535 = 0% 油墨），lcms2 要正向值
    // 2. **字节序**：PSD 是大端，lcms2 的 CMYK_16 按小端解读 → 交换高低字节
    //
    // 反相在 u16 上等价于逐字节取反，与字节交换可任意顺序组合。
    type Cmyk16 = [u8; 8];
    let mut src: Vec<Cmyk16> = Vec::with_capacity(n);

    let c_iter = cp.chunks_exact(2);
    let m_iter = mp.chunks_exact(2);
    let y_iter = yp.chunks_exact(2);
    let k_iter = kp.chunks_exact(2);

    for (((c, m), y), k) in c_iter.zip(m_iter).zip(y_iter).zip(k_iter).take(n) {
        // 大端 [hi,lo] → 小端 [lo',hi']，其中 ' 表示取反
        src.push([
            !c[1], !c[0],
            !m[1], !m[0],
            !y[1], !y[0],
            !k[1], !k[0],
        ]);
    }

    let srgb = Profile::new_srgb();
    let t = Transform::new(
        &in_prof,
        PixelFormat::CMYK_16,
        &srgb,
        PixelFormat::RGB_8,
        Intent::Perceptual,
    )
    .map_err(|e| ColorError::Transform(format!("CMYK16 变换创建失败: {e:?}")))?;

    let mut dst: Vec<[u8; 3]> = vec![[0u8; 3]; n];
    t.transform_pixels(&src, &mut dst);

    let mut rgb = vec![0u8; n * 3];
    for (i, px) in dst.iter().enumerate() {
        rgb[i * 3] = px[0];
        rgb[i * 3 + 1] = px[1];
        rgb[i * 3 + 2] = px[2];
    }
    Ok(rgb)
}

/// 灰度 8-bit → RGB8（直接复制三份）。
fn gray_to_rgb_8(gp: &[u8], n: usize) -> Vec<u8> {
    let mut rgb = vec![0u8; n * 3];
    for i in 0..n {
        let g = gp[i];
        rgb[i * 3] = g;
        rgb[i * 3 + 1] = g;
        rgb[i * 3 + 2] = g;
    }
    rgb
}

/// 灰度 16-bit → RGB8（取高字节，等价于 v/256）。
fn gray_to_rgb_16(gp: &[u8], n: usize) -> Vec<u8> {
    let mut rgb = vec![0u8; n * 3];
    for i in 0..n {
        // 大端：高字节在低位索引
        let g = gp[i * 2];
        rgb[i * 3] = g;
        rgb[i * 3 + 1] = g;
        rgb[i * 3 + 2] = g;
    }
    rgb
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
