//! 缩放、线性光空间降采样、预乘 Alpha 与双档位 WebP 编码。
//!
//! 对齐 `docs/qt_6_quick_rust-缩略图方案.md` §3.1 / §5.2 / §5.3：
//! - 性能档（Speed）：sRGB 空间直算 + `CatmullRom`，WebP `Q=75 / method=1 / sharp_yuv=false`；
//! - 质量档（Quality）：sRGB → 线性光 `U16x4` + `Lanczos3` → sRGB，WebP `Q=85 / method=2 / sharp_yuv=true / alpha_q=90`；
//! - 极端长/宽图防糊裁切（`SourceCropRect`）；
//! - SIMD 预乘 Alpha（`MulDiv`），对齐 `QImage::Format_RGBA8888_Premultiplied` 零拷贝上屏。

use std::cell::RefCell;
use std::sync::OnceLock;

use fast_image_resize::images::{Image as FirImage, ImageRef as FirImageRef};
use fast_image_resize::{
    create_srgb_mapper, FilterType, MulDiv, PixelComponentMapper, PixelType, ResizeAlg,
    ResizeOptions, Resizer,
};

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;
use super::thumb_policy::{SourceCropRect, ThumbGeometryPlan, ThumbTier, WebpThumbConfig};

thread_local! {
    /// 每工作线程复用 `fast_image_resize::Resizer` 内部草稿缓冲，避免单图反复堆分配。
    static TLS_RESIZER: RefCell<Resizer> = RefCell::new(Resizer::new());
}

/// 默认 WebP 质量（向后兼容旧接口）。
pub const DEFAULT_WEBP_QUALITY: u8 = 82;

/// 缩略图默认长边上限（向后兼容旧接口）。
pub const DEFAULT_THUMB_MAX_EDGE: u32 = 400;

/// 预览图默认长边上限（Lightbox 用）。
pub const DEFAULT_PREVIEW_MAX_EDGE: u32 = 2560;

/// 进程级共享 sRGB ↔ Linear LUT 映射表（仅构建一次，零重复分配）。
fn srgb_mapper() -> &'static PixelComponentMapper {
    static MAPPER: OnceLock<PixelComponentMapper> = OnceLock::new();
    MAPPER.get_or_init(create_srgb_mapper)
}

/// 缩放策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeMode {
    /// 长边不超过 `max_edge`，按比例缩小；小图**不放大**（避免模糊）
    Fit,
    /// 强制缩放到精确宽高（可能变形）
    Exact { width: u32, height: u32 },
}

/// 计算等比缩放后的目标尺寸（长边不超 `max_edge`，小图不放大）。
pub fn fit_dimensions(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (1, 1);
    }
    if max_edge == 0 {
        return (width, height);
    }

    let long_edge = width.max(height);
    if long_edge <= max_edge {
        return (width, height);
    }

    let scale = f64::from(max_edge) / f64::from(long_edge);
    let w = (f64::from(width) * scale).round().max(1.0) as u32;
    let h = (f64::from(height) * scale).round().max(1.0) as u32;
    (w.min(max_edge), h.min(max_edge))
}

/// 按 [`ResizeMode`] 缩放图像。
pub fn resize(src: &DecodedImage, mode: ResizeMode) -> MiaoResult<DecodedImage> {
    let (tw, th) = match mode {
        ResizeMode::Fit => fit_dimensions(src.width, src.height, DEFAULT_THUMB_MAX_EDGE),
        ResizeMode::Exact { width, height } => {
            if width == 0 || height == 0 {
                return Err(MiaoError::InvalidArgs("缩放目标尺寸不得为 0".into()));
            }
            (width, height)
        }
    };
    resize_to(src, tw, th)
}

/// 缩放到指定尺寸（默认 Lanczos3）。
pub fn resize_to(src: &DecodedImage, target_w: u32, target_h: u32) -> MiaoResult<DecodedImage> {
    resize_srgb_with_filter(src, None, target_w, target_h, FilterType::Lanczos3)
}

/// 按缩略图几何方案与渲染档位执行降采样（支持极端长宽比裁切与质量档线性光空间缩放）。
pub fn resize_for_thumb(
    src: &DecodedImage,
    plan: &ThumbGeometryPlan,
    tier: ThumbTier,
) -> MiaoResult<DecodedImage> {
    if plan.target_w == 0 || plan.target_h == 0 {
        return Err(MiaoError::InvalidArgs("缩放目标尺寸不得为 0".into()));
    }

    // 尺寸完全一致且无裁切：直接返回
    if plan.crop_src.is_none() && plan.target_w == src.width && plan.target_h == src.height {
        return Ok(src.clone());
    }

    match tier {
        ThumbTier::Speed => {
            // 性能档：sRGB 空间直算 + CatmullRom SIMD 卷积核
            resize_srgb_with_filter(
                src,
                plan.crop_src,
                plan.target_w,
                plan.target_h,
                FilterType::CatmullRom,
            )
        }
        ThumbTier::Quality => {
            // 质量档：sRGB -> Linear U16x4 -> Lanczos3 -> sRGB U8x4
            resize_linear_lanczos3(src, plan.crop_src, plan.target_w, plan.target_h)
        }
    }
}

/// 接管 `DecodedImage` 所有权的降采样版本：对含透明通道的大图直接原地 premultiply，
/// 免除一次全尺寸 `src.rgba.clone()`（24MP+ 峰值再省 ~100 MB）。
pub fn resize_for_thumb_owned(
    mut src: DecodedImage,
    plan: &ThumbGeometryPlan,
    tier: ThumbTier,
) -> MiaoResult<DecodedImage> {
    if plan.target_w == 0 || plan.target_h == 0 {
        return Err(MiaoError::InvalidArgs("缩放目标尺寸不得为 0".into()));
    }
    if plan.crop_src.is_none() && plan.target_w == src.width && plan.target_h == src.height {
        return Ok(src);
    }

    match tier {
        ThumbTier::Speed => resize_srgb_owned_with_filter(
            &mut src,
            plan.crop_src,
            plan.target_w,
            plan.target_h,
            FilterType::CatmullRom,
        ),
        ThumbTier::Quality => {
            let (eff_src_w, eff_src_h) = match plan.crop_src {
                Some(c) => (
                    c.w.min(src.width.saturating_sub(c.x)).max(1),
                    c.h.min(src.height.saturating_sub(c.y)).max(1),
                ),
                None => (src.width, src.height),
            };
            let eff_pixels = u64::from(eff_src_w).saturating_mul(u64::from(eff_src_h));
            let target_long = plan.target_w.max(plan.target_h);
            if eff_src_w.max(eff_src_h) > target_long.saturating_mul(2) || eff_pixels > 8_000_000 {
                let mut pre_w = plan.target_w.saturating_mul(2).min(eff_src_w).max(1);
                let mut pre_h = plan.target_h.saturating_mul(2).min(eff_src_h).max(1);
                let pre_px = u64::from(pre_w).saturating_mul(u64::from(pre_h));
                if pre_px > 8_000_000 {
                    let scale = (8_000_000.0_f64 / pre_px as f64).sqrt();
                    pre_w = ((f64::from(pre_w) * scale).floor() as u32)
                        .max(plan.target_w)
                        .max(1);
                    pre_h = ((f64::from(pre_h) * scale).floor() as u32)
                        .max(plan.target_h)
                        .max(1);
                }
                let pre = resize_srgb_owned_with_filter(
                    &mut src,
                    plan.crop_src,
                    pre_w,
                    pre_h,
                    FilterType::CatmullRom,
                )?;
                drop(src);
                resize_linear_lanczos3(&pre, None, plan.target_w, plan.target_h)
            } else {
                resize_linear_lanczos3(&src, plan.crop_src, plan.target_w, plan.target_h)
            }
        }
    }
}

#[inline]
fn image_has_transparency(src: &DecodedImage) -> bool {
    src.has_alpha && src.rgba.chunks_exact(4).any(|px| px[3] < 255)
}

/// 可变原地预乘版本：当 `crop` 为 `None` 且含透明像素时，直接原地 `multiply_alpha_inplace`，零缓冲克隆。
fn resize_srgb_owned_with_filter(
    src: &mut DecodedImage,
    crop: Option<SourceCropRect>,
    target_w: u32,
    target_h: u32,
    filter: FilterType,
) -> MiaoResult<DecodedImage> {
    if crop.is_some() || !image_has_transparency(src) {
        return resize_srgb_with_filter(src, crop, target_w, target_h, filter);
    }

    let mut dst = FirImage::new(target_w, target_h, PixelType::U8x4);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    let src_pixels = u64::from(src.width).saturating_mul(u64::from(src.height));
    let mut premul_src =
        FirImage::from_slice_u8(src.width, src.height, &mut src.rgba, PixelType::U8x4)
            .map_err(|e| MiaoError::DecodeFailed(format!("构建原地预乘源视图失败: {e}")))?;
    let mul_div = MulDiv::new();
    mul_div
        .multiply_alpha_inplace(&mut premul_src)
        .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 原地预乘 Alpha 失败: {e}")))?;
    TLS_RESIZER.with(|cell| {
        let mut resizer = cell.borrow_mut();
        let res = resizer
            .resize(&premul_src, &mut dst, &options)
            .map_err(|e| MiaoError::DecodeFailed(format!("缩放失败: {e}")));
        if src_pixels > 4_000_000 {
            resizer.reset_internal_buffers();
        }
        res
    })?;
    mul_div
        .divide_alpha_inplace(&mut dst)
        .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 解除预乘 Alpha 失败: {e}")))?;
    DecodedImage::new_with_alpha(target_w, target_h, dst.into_vec(), true)
}

/// sRGB 空间直算缩放（支持零拷贝源图裁切框；含半透明像素自动预乘 Alpha 防黑边渗色）。
fn resize_srgb_with_filter(
    src: &DecodedImage,
    crop: Option<SourceCropRect>,
    target_w: u32,
    target_h: u32,
    filter: FilterType,
) -> MiaoResult<DecodedImage> {
    if target_w == 0 || target_h == 0 {
        return Err(MiaoError::InvalidArgs("缩放目标尺寸不得为 0".into()));
    }
    if crop.is_none() && target_w == src.width && target_h == src.height {
        return Ok(src.clone());
    }

    let has_transparency = image_has_transparency(src);
    let mut dst = FirImage::new(target_w, target_h, PixelType::U8x4);
    let mut options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    if let Some(c) = crop {
        options = options.crop(f64::from(c.x), f64::from(c.y), f64::from(c.w), f64::from(c.h));
    }

    let src_pixels = u64::from(src.width).saturating_mul(u64::from(src.height));
    if has_transparency {
        // 若存在裁切框，仅拷贝裁切区域做预乘，避免克隆整张 50MP 原图
        let (mut premul_src, eff_options) = if let Some(c) = crop {
            let cw = c.w.min(src.width.saturating_sub(c.x)).max(1);
            let ch = c.h.min(src.height.saturating_sub(c.y)).max(1);
            let mut sub = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
            let row_bytes = (cw as usize) * 4;
            for y in c.y..(c.y + ch) {
                let start = ((y as usize) * (src.width as usize) + (c.x as usize)) * 4;
                sub.extend_from_slice(&src.rgba[start..start + row_bytes]);
            }
            let img = FirImage::from_vec_u8(cw, ch, sub, PixelType::U8x4)
                .map_err(|e| MiaoError::DecodeFailed(format!("构建预乘裁切源图像失败: {e}")))?;
            (img, ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter)))
        } else {
            let img = FirImage::from_vec_u8(src.width, src.height, src.rgba.clone(), PixelType::U8x4)
                .map_err(|e| MiaoError::DecodeFailed(format!("构建预乘源图像失败: {e}")))?;
            (img, options)
        };
        let mul_div = MulDiv::new();
        mul_div
            .multiply_alpha_inplace(&mut premul_src)
            .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 预乘 Alpha 失败: {e}")))?;
        TLS_RESIZER.with(|cell| {
            let mut resizer = cell.borrow_mut();
            let res = resizer
                .resize(&premul_src, &mut dst, &eff_options)
                .map_err(|e| MiaoError::DecodeFailed(format!("缩放失败: {e}")));
            if src_pixels > 4_000_000 {
                resizer.reset_internal_buffers();
            }
            res
        })?;
        mul_div
            .divide_alpha_inplace(&mut dst)
            .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 解除预乘 Alpha 失败: {e}")))?;
    } else {
        let src_view = FirImageRef::new(src.width, src.height, &src.rgba, PixelType::U8x4)
            .map_err(|e| MiaoError::DecodeFailed(format!("构建源图像视图失败: {e}")))?;
        TLS_RESIZER.with(|cell| {
            let mut resizer = cell.borrow_mut();
            let res = resizer
                .resize(&src_view, &mut dst, &options)
                .map_err(|e| MiaoError::DecodeFailed(format!("缩放失败: {e}")));
            if src_pixels > 4_000_000 {
                resizer.reset_internal_buffers();
            }
            res
        })?;
    }

    DecodedImage::new_with_alpha(target_w, target_h, dst.into_vec(), has_transparency)
}

/// 质量档：先提取裁切区（若有）并在超高像素原图（>4× 目标）上先做 2× 中间降采样控内存峰值，
/// 再转线性光 `U16x4` 执行 `Lanczos3` 卷积缩放，最后映射回 sRGB `U8x4`。
fn resize_linear_lanczos3(
    src: &DecodedImage,
    crop: Option<SourceCropRect>,
    target_w: u32,
    target_h: u32,
) -> MiaoResult<DecodedImage> {
    // 防止高像素原图在多线程同时分配 130~640MB U16x4 缓冲导致堆峰暴涨：
    // 超过 2× 目标边长或超过 8MP 时，先用 sRGB CatmullRom 预降采样到 2× 目标边长（并控像素量 <= 8MP）
    let (eff_src_w, eff_src_h) = match crop {
        Some(c) => (
            c.w.min(src.width.saturating_sub(c.x)).max(1),
            c.h.min(src.height.saturating_sub(c.y)).max(1),
        ),
        None => (src.width, src.height),
    };
    let eff_pixels = u64::from(eff_src_w).saturating_mul(u64::from(eff_src_h));
    let target_long = target_w.max(target_h);
    let pre_src_storage: DecodedImage;
    let (work_src, work_crop) = if eff_src_w.max(eff_src_h) > target_long.saturating_mul(2)
        || eff_pixels > 8_000_000
    {
        let mut pre_w = target_w.saturating_mul(2).min(eff_src_w).max(1);
        let mut pre_h = target_h.saturating_mul(2).min(eff_src_h).max(1);
        let pre_px = u64::from(pre_w).saturating_mul(u64::from(pre_h));
        if pre_px > 8_000_000 {
            let scale = (8_000_000.0_f64 / pre_px as f64).sqrt();
            pre_w = ((f64::from(pre_w) * scale).floor() as u32).max(target_w).max(1);
            pre_h = ((f64::from(pre_h) * scale).floor() as u32).max(target_h).max(1);
        }
        pre_src_storage =
            resize_srgb_with_filter(src, crop, pre_w, pre_h, FilterType::CatmullRom)?;
        (&pre_src_storage, None)
    } else {
        (src, crop)
    };

    let (cropped_buf, src_w, src_h);
    let src_slice: &[u8] = if let Some(c) = work_crop {
        let cw = c.w.min(work_src.width.saturating_sub(c.x)).max(1);
        let ch = c.h.min(work_src.height.saturating_sub(c.y)).max(1);
        let mut sub = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
        let row_bytes = (cw as usize) * 4;
        for y in c.y..(c.y + ch) {
            let start = ((y as usize) * (work_src.width as usize) + (c.x as usize)) * 4;
            sub.extend_from_slice(&work_src.rgba[start..start + row_bytes]);
        }
        cropped_buf = sub;
        src_w = cw;
        src_h = ch;
        &cropped_buf
    } else {
        src_w = work_src.width;
        src_h = work_src.height;
        &work_src.rgba
    };

    if src_w == target_w && src_h == target_h {
        return DecodedImage::new_with_alpha(
            target_w,
            target_h,
            src_slice.to_vec(),
            work_src.has_alpha,
        );
    }

    let src_u8 = FirImageRef::new(src_w, src_h, src_slice, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("构建线性源视图失败: {e}")))?;

    let mapper = srgb_mapper();
    let mut linear_src = FirImage::new(src_w, src_h, PixelType::U16x4);
    mapper
        .forward_map(&src_u8, &mut linear_src)
        .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 转线性空间失败: {e}")))?;

    // 在线性光空间内执行预乘 Alpha + Lanczos3 卷积 + 解除预乘，防止半透明边缘黑边渗色
    let mul_div = MulDiv::new();
    let has_transparency = work_src.has_alpha && src_slice.chunks_exact(4).any(|px| px[3] < 255);
    if has_transparency {
        mul_div
            .multiply_alpha_inplace(&mut linear_src)
            .map_err(|e| MiaoError::DecodeFailed(format!("线性预乘 Alpha 失败: {e}")))?;
    }

    let mut linear_dst = FirImage::new(target_w, target_h, PixelType::U16x4);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    TLS_RESIZER.with(|cell| {
        let mut resizer = cell.borrow_mut();
        let res = resizer
            .resize(&linear_src, &mut linear_dst, &options)
            .map_err(|e| MiaoError::DecodeFailed(format!("线性光 Lanczos3 缩放失败: {e}")));
        // 线性光 U16x4 草稿缓冲可达数十至上百 MB，结束后立即释放防止常驻工作线程 TLS
        resizer.reset_internal_buffers();
        res
    })?;

    if has_transparency {
        mul_div
            .divide_alpha_inplace(&mut linear_dst)
            .map_err(|e| MiaoError::DecodeFailed(format!("线性解除预乘 Alpha 失败: {e}")))?;
    }

    let mut dst_u8 = FirImage::new(target_w, target_h, PixelType::U8x4);
    mapper
        .backward_map(&linear_dst, &mut dst_u8)
        .map_err(|e| MiaoError::DecodeFailed(format!("线性转 sRGB 失败: {e}")))?;

    DecodedImage::new_with_alpha(target_w, target_h, dst_u8.into_vec(), has_transparency)
}

/// 若图像可能含透明通道，就地执行 RGBA8888 直通 Alpha → 预乘 Alpha；
/// 已知全不透明（`!img.has_alpha`）时 0 扫描直接返回。
pub fn premultiply_image_inplace(img: &mut DecodedImage) -> MiaoResult<()> {
    if !img.has_alpha {
        return Ok(());
    }
    premultiply_rgba_inplace(&mut img.rgba, img.width, img.height)
}

/// 就地执行 RGBA8888 直通 Alpha → 预乘 Alpha（SIMD 加速，精确对齐 `QImage::Format_RGBA8888_Premultiplied`）。
pub fn premultiply_rgba_inplace(rgba: &mut [u8], width: u32, height: u32) -> MiaoResult<()> {
    if width == 0 || height == 0 || rgba.is_empty() {
        return Ok(());
    }
    // 快路径：若全图不透明（常见 JPG / 无透明图），无需逐像素乘法
    if rgba.chunks_exact(4).all(|px| px[3] == 255) {
        return Ok(());
    }
    let mut img = FirImage::from_slice_u8(width, height, rgba, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("预乘 Alpha 视图构建失败: {e}")))?;
    MulDiv::new()
        .multiply_alpha_inplace(&mut img)
        .map_err(|e| MiaoError::DecodeFailed(format!("预乘 Alpha 计算失败: {e}")))?;
    Ok(())
}

/// 编码为 WebP（默认配置，向后兼容旧接口）。
pub fn encode_webp(img: &DecodedImage, quality: u8) -> Vec<u8> {
    let q = quality.clamp(1, 100);
    let encoder = webp::Encoder::from_rgba(&img.rgba, img.width, img.height);
    let encoded = encoder.encode(f32::from(q));
    encoded.to_vec()
}

/// 按档位高级参数编码 WebP（支持 `method`、`use_sharp_yuv`、`alpha_quality`，§5.2）。
pub fn encode_webp_with_config(img: &DecodedImage, cfg: WebpThumbConfig) -> Vec<u8> {
    let encoder = webp::Encoder::from_rgba(&img.rgba, img.width, img.height);
    if let Ok(mut wcfg) = webp::WebPConfig::new() {
        wcfg.lossless = 0;
        wcfg.quality = cfg.quality.clamp(1.0, 100.0);
        wcfg.method = cfg.method.clamp(0, 6);
        wcfg.use_sharp_yuv = if cfg.use_sharp_yuv { 1 } else { 0 };
        wcfg.alpha_compression = 1;
        wcfg.alpha_quality = cfg.alpha_quality.clamp(0, 100);
        if let Ok(mem) = encoder.encode_advanced(&wcfg) {
            return mem.to_vec();
        }
    }
    encoder.encode(cfg.quality.clamp(1.0, 100.0)).to_vec()
}

/// 一步到位：缩放 + 编码为 WebP。
pub fn make_webp(
    src: &DecodedImage,
    max_edge: u32,
    quality: u8,
) -> MiaoResult<(Vec<u8>, u32, u32)> {
    let (tw, th) = fit_dimensions(src.width, src.height, max_edge);
    let resized = resize_to(src, tw, th)?;
    let webp = encode_webp(&resized, quality);
    Ok((webp, resized.width, resized.height))
}

/// 校验 WebP 容器头，供测试与缓存完整性检查使用。
pub fn is_valid_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

#[cfg(test)]
#[path = "resize_tests.rs"]
mod tests;
