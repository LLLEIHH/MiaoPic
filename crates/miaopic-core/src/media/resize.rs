//! 缩放、线性光空间降采样、预乘 Alpha 与双档位 WebP 编码。

use std::cell::RefCell;
use std::sync::OnceLock;

use fast_image_resize::images::{Image as FirImage, ImageRef as FirImageRef};
use fast_image_resize::{
    create_srgb_mapper, FilterType, IntoImageView, MulDiv, PixelComponentMapper, PixelType,
    ResizeAlg, ResizeOptions, Resizer,
};

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;
use super::format::ImageFormat;
use super::thumb_policy::{SourceCropRect, ThumbGeometryPlan, ThumbTier, WebpThumbConfig};

thread_local! {
    static TLS_RESIZER: RefCell<Resizer> = RefCell::new(Resizer::new());
}

pub const DEFAULT_WEBP_QUALITY: u8 = 82;
pub const DEFAULT_THUMB_MAX_EDGE: u32 = 400;
pub const DEFAULT_PREVIEW_MAX_EDGE: u32 = 2560;

fn srgb_mapper() -> &'static PixelComponentMapper {
    static MAPPER: OnceLock<PixelComponentMapper> = OnceLock::new();
    MAPPER.get_or_init(create_srgb_mapper)
}

/// 计算等比缩放后的目标尺寸（长边不超 `max_edge`，小图不放大）。
pub fn fit_dimensions(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (1, 1);
    }
    let long_edge = width.max(height);
    if max_edge == 0 || long_edge <= max_edge {
        return (width, height);
    }
    let scale = f64::from(max_edge) / f64::from(long_edge);
    let w = (f64::from(width) * scale).round().max(1.0) as u32;
    let h = (f64::from(height) * scale).round().max(1.0) as u32;
    (w.min(max_edge), h.min(max_edge))
}

/// 若图像长边超过 `max_edge`（且 `max_edge > 0`），按等比 Lanczos3 缩至目标尺寸，否则零拷贝原样返回（含透明通道原地预乘免全图克隆）。
pub(crate) fn fit_and_resize(mut img: DecodedImage, max_edge: u32) -> MiaoResult<DecodedImage> {
    if max_edge == 0 || (img.width <= max_edge && img.height <= max_edge) {
        return Ok(img);
    }
    let (tw, th) = fit_dimensions(img.width, img.height, max_edge);
    resize_srgb_owned_with_filter(&mut img, None, tw, th, FilterType::Lanczos3)
}

/// 对流式解码条带执行水平方向 SIMD Lanczos3 缩放（仅用于已按需预乘的 RGBA8 条带）。
pub(crate) fn resize_rgba_strip_horizontal(
    src_rgba: &[u8],
    src_w: u32,
    strip_h: u32,
    dst_rgba: &mut [u8],
    dst_w: u32,
) -> MiaoResult<()> {
    let src_view = FirImageRef::new(src_w, strip_h, src_rgba, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("构建条带源视图失败: {e}")))?;
    let mut dst_view = FirImage::from_slice_u8(dst_w, strip_h, dst_rgba, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("构建条带目标视图失败: {e}")))?;
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
        .use_alpha(false);
    TLS_RESIZER.with(|cell| {
        let mut resizer = cell.borrow_mut();
        resizer
            .resize(&src_view, &mut dst_view, &options)
            .map_err(|e| MiaoError::DecodeFailed(format!("条带水平缩放失败: {e}")))
    })
}

/// 释放当前线程 `TLS_RESIZER` 内部临时工作缓冲（处理完超大图像后调用，避免线程长期占留峰值缓冲）。
pub(crate) fn reset_tls_resizer_buffers() {
    TLS_RESIZER.with(|cell| {
        cell.borrow_mut().reset_internal_buffers();
    });
}

pub fn resize_to(src: &DecodedImage, target_w: u32, target_h: u32) -> MiaoResult<DecodedImage> {
    resize_srgb_with_filter(src, None, target_w, target_h, FilterType::Lanczos3)
}

pub fn resize_for_thumb(
    src: &DecodedImage,
    plan: &ThumbGeometryPlan,
    tier: ThumbTier,
) -> MiaoResult<DecodedImage> {
    if plan.target_w == 0 || plan.target_h == 0 {
        return Err(MiaoError::InvalidArgs("缩放目标尺寸不得为 0".into()));
    }
    if plan.crop_src.is_none() && plan.target_w == src.width && plan.target_h == src.height {
        return Ok(src.clone());
    }
    match tier {
        ThumbTier::Speed => resize_srgb_with_filter(src, plan.crop_src, plan.target_w, plan.target_h, FilterType::CatmullRom),
        ThumbTier::Quality => resize_linear_lanczos3(src, plan.crop_src, plan.target_w, plan.target_h),
    }
}

/// 接管所有权的降采样（感知是否带待转换的非 sRGB ICC）：
/// - 含非 sRGB 延迟 ICC 时，严禁提前套用固定 sRGB 伪线性化（`create_srgb_mapper`），
///   改为 Straight Alpha → SIMD 预乘 → `fast_image_resize`（质量档 Lanczos3 / 性能档 CatmullRom）→ 反预乘，
///   再交由调用方在小缩略图上运行 `moxcms`。
pub fn resize_for_thumb_owned_with_icc(
    mut src: DecodedImage,
    plan: &ThumbGeometryPlan,
    tier: ThumbTier,
    has_non_srgb_icc: bool,
) -> MiaoResult<DecodedImage> {
    if !has_non_srgb_icc {
        return resize_for_thumb_owned(src, plan, tier);
    }
    if plan.target_w == 0 || plan.target_h == 0 {
        return Err(MiaoError::InvalidArgs("缩放目标尺寸不得为 0".into()));
    }
    if plan.crop_src.is_none() && plan.target_w == src.width && plan.target_h == src.height {
        return Ok(src);
    }
    let filter = if tier.is_quality() { FilterType::Lanczos3 } else { FilterType::CatmullRom };
    if tier.is_quality() {
        if let Some((pre_w, pre_h)) =
            compute_pre_downscale_dims(src.width, src.height, plan.crop_src, plan.target_w, plan.target_h)
        {
            let mut pre = resize_srgb_owned_with_filter(&mut src, plan.crop_src, pre_w, pre_h, FilterType::CatmullRom)?;
            drop(src);
            return resize_srgb_owned_with_filter(&mut pre, None, plan.target_w, plan.target_h, FilterType::Lanczos3);
        }
    }
    resize_srgb_owned_with_filter(&mut src, plan.crop_src, plan.target_w, plan.target_h, filter)
}

/// 接管所有权的降采样：含透明通道的大图原地 premultiply，免除全尺寸缓冲克隆。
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
        ThumbTier::Speed => resize_srgb_owned_with_filter(&mut src, plan.crop_src, plan.target_w, plan.target_h, FilterType::CatmullRom),
        ThumbTier::Quality => {
            if let Some((pre_w, pre_h)) = compute_pre_downscale_dims(src.width, src.height, plan.crop_src, plan.target_w, plan.target_h) {
                let pre = resize_srgb_owned_with_filter(&mut src, plan.crop_src, pre_w, pre_h, FilterType::CatmullRom)?;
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

fn run_tls_resizer(
    src: &impl IntoImageView,
    dst: &mut FirImage<'static>,
    options: &ResizeOptions,
    reset_bufs: bool,
    err_ctx: &str,
) -> MiaoResult<()> {
    TLS_RESIZER.with(|cell| {
        let mut resizer = cell.borrow_mut();
        let res = resizer
            .resize(src, dst, options)
            .map_err(|e| MiaoError::DecodeFailed(format!("{err_ctx}: {e}")));
        if reset_bufs {
            resizer.reset_internal_buffers();
        }
        res
    })
}

fn validate_crop_rect(src_w: u32, src_h: u32, c: SourceCropRect) -> MiaoResult<SourceCropRect> {
    if c.w == 0 || c.h == 0 || c.x >= src_w || c.y >= src_h {
        return Err(MiaoError::InvalidArgs(format!(
            "裁切框越界或为空：crop=({}, {}, {}×{}), src={}×{}",
            c.x, c.y, c.w, c.h, src_w, src_h
        )));
    }
    Ok(SourceCropRect {
        x: c.x,
        y: c.y,
        w: c.w.min(src_w - c.x),
        h: c.h.min(src_h - c.y),
    })
}

fn crop_rgba_subregion(src: &DecodedImage, c: SourceCropRect) -> MiaoResult<(u32, u32, Vec<u8>)> {
    let clamped = validate_crop_rect(src.width, src.height, c)?;
    let row_bytes = (clamped.w as usize)
        .checked_mul(4)
        .ok_or_else(|| MiaoError::InvalidArgs("裁切行字节数溢出".into()))?;
    let total_bytes = row_bytes
        .checked_mul(clamped.h as usize)
        .ok_or_else(|| MiaoError::InvalidArgs("裁切缓冲字节数溢出".into()))?;
    let mut sub = Vec::with_capacity(total_bytes);
    for y in clamped.y..(clamped.y + clamped.h) {
        let start = ((y as usize) * (src.width as usize) + (clamped.x as usize)) * 4;
        let row = src
            .rgba
            .get(start..start + row_bytes)
            .ok_or_else(|| MiaoError::InvalidArgs("裁切区域超出源像素缓冲区范围".into()))?;
        sub.extend_from_slice(row);
    }
    Ok((clamped.w, clamped.h, sub))
}

/// 防止高像素原图在多线程同时分配百 MB 级 U16x4 缓冲：超过 2× 目标边长或 >8MP 时计算预降采样尺寸。
fn compute_pre_downscale_dims(
    src_w: u32,
    src_h: u32,
    crop: Option<SourceCropRect>,
    target_w: u32,
    target_h: u32,
) -> Option<(u32, u32)> {
    let (eff_w, eff_h) = match crop {
        Some(c) => (c.w.min(src_w.saturating_sub(c.x)).max(1), c.h.min(src_h.saturating_sub(c.y)).max(1)),
        None => (src_w, src_h),
    };
    let eff_px = u64::from(eff_w).saturating_mul(u64::from(eff_h));
    if eff_w.max(eff_h) <= target_w.max(target_h).saturating_mul(2) && eff_px <= 8_000_000 {
        return None;
    }
    let mut pre_w = target_w.saturating_mul(2).min(eff_w).max(1);
    let mut pre_h = target_h.saturating_mul(2).min(eff_h).max(1);
    let pre_px = u64::from(pre_w).saturating_mul(u64::from(pre_h));
    if pre_px > 8_000_000 {
        let scale = (8_000_000.0_f64 / pre_px as f64).sqrt();
        pre_w = ((f64::from(pre_w) * scale).floor() as u32).max(target_w).max(1);
        pre_h = ((f64::from(pre_h) * scale).floor() as u32).max(target_h).max(1);
    }
    Some((pre_w, pre_h))
}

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
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(filter))
        .use_alpha(false);
    let mut premul_src = FirImage::from_slice_u8(src.width, src.height, &mut src.rgba, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("构建原地预乘源视图失败: {e}")))?;
    let mul_div = MulDiv::new();
    mul_div
        .multiply_alpha_inplace(&mut premul_src)
        .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 原地预乘 Alpha 失败: {e}")))?;
    let reset = u64::from(src.width).saturating_mul(u64::from(src.height)) > 4_000_000;
    run_tls_resizer(&premul_src, &mut dst, &options, reset, "缩放失败")?;
    mul_div
        .divide_alpha_inplace(&mut dst)
        .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 解除预乘 Alpha 失败: {e}")))?;
    DecodedImage::new_with_alpha(target_w, target_h, dst.into_vec(), true)
}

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

    let mut options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(filter))
        .use_alpha(false);
    if let Some(c) = crop {
        let clamped = validate_crop_rect(src.width, src.height, c)?;
        options = options.crop(
            f64::from(clamped.x),
            f64::from(clamped.y),
            f64::from(clamped.w),
            f64::from(clamped.h),
        );
    }

    let has_transparency = image_has_transparency(src);
    let mut dst = FirImage::new(target_w, target_h, PixelType::U8x4);
    let reset = u64::from(src.width).saturating_mul(u64::from(src.height)) > 4_000_000;

    if has_transparency {
        let (mut premul_src, eff_options) = if let Some(c) = crop {
            let (cw, ch, sub) = crop_rgba_subregion(src, c)?;
            let img = FirImage::from_vec_u8(cw, ch, sub, PixelType::U8x4)
                .map_err(|e| MiaoError::DecodeFailed(format!("构建预乘裁切源图像失败: {e}")))?;
            (img, ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter)).use_alpha(false))
        } else {
            let img = FirImage::from_vec_u8(src.width, src.height, src.rgba.clone(), PixelType::U8x4)
                .map_err(|e| MiaoError::DecodeFailed(format!("构建预乘源图像失败: {e}")))?;
            (img, options)
        };
        let mul_div = MulDiv::new();
        mul_div
            .multiply_alpha_inplace(&mut premul_src)
            .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 预乘 Alpha 失败: {e}")))?;
        run_tls_resizer(&premul_src, &mut dst, &eff_options, reset, "缩放失败")?;
        mul_div
            .divide_alpha_inplace(&mut dst)
            .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 解除预乘 Alpha 失败: {e}")))?;
    } else {
        let src_view = FirImageRef::new(src.width, src.height, &src.rgba, PixelType::U8x4)
            .map_err(|e| MiaoError::DecodeFailed(format!("构建源图像视图失败: {e}")))?;
        run_tls_resizer(&src_view, &mut dst, &options, reset, "缩放失败")?;
    }

    DecodedImage::new_with_alpha(target_w, target_h, dst.into_vec(), has_transparency)
}

fn resize_linear_lanczos3(
    src: &DecodedImage,
    crop: Option<SourceCropRect>,
    target_w: u32,
    target_h: u32,
) -> MiaoResult<DecodedImage> {
    if target_w == 0 || target_h == 0 {
        return Err(MiaoError::InvalidArgs("缩放目标尺寸不得为 0".into()));
    }
    let validated_crop = crop.map(|c| validate_crop_rect(src.width, src.height, c)).transpose()?;

    let pre_storage: DecodedImage;
    let (work_src, work_crop) = if let Some((pre_w, pre_h)) =
        compute_pre_downscale_dims(src.width, src.height, validated_crop, target_w, target_h)
    {
        pre_storage = resize_srgb_with_filter(src, validated_crop, pre_w, pre_h, FilterType::CatmullRom)?;
        (&pre_storage, None)
    } else {
        (src, validated_crop)
    };

    let cropped_buf: Vec<u8>;
    let (src_slice, src_w, src_h) = if let Some(c) = work_crop {
        let (cw, ch, sub) = crop_rgba_subregion(work_src, c)?;
        cropped_buf = sub;
        (cropped_buf.as_slice(), cw, ch)
    } else {
        (work_src.rgba.as_slice(), work_src.width, work_src.height)
    };

    if src_w == target_w && src_h == target_h {
        return DecodedImage::new_with_alpha(target_w, target_h, src_slice.to_vec(), work_src.has_alpha);
    }

    let src_u8 = FirImageRef::new(src_w, src_h, src_slice, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("构建线性源视图失败: {e}")))?;
    let mapper = srgb_mapper();
    let mut linear_src = FirImage::new(src_w, src_h, PixelType::U16x4);
    mapper
        .forward_map(&src_u8, &mut linear_src)
        .map_err(|e| MiaoError::DecodeFailed(format!("sRGB 转线性空间失败: {e}")))?;

    let mul_div = MulDiv::new();
    let has_transparency = work_src.has_alpha && src_slice.chunks_exact(4).any(|px| px[3] < 255);
    if has_transparency {
        mul_div
            .multiply_alpha_inplace(&mut linear_src)
            .map_err(|e| MiaoError::DecodeFailed(format!("线性预乘 Alpha 失败: {e}")))?;
    }

    let mut linear_dst = FirImage::new(target_w, target_h, PixelType::U16x4);
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
        .use_alpha(false);
    run_tls_resizer(&linear_src, &mut linear_dst, &options, true, "线性光 Lanczos3 缩放失败")?;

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

pub fn premultiply_image_inplace(img: &mut DecodedImage) -> MiaoResult<()> {
    if !img.has_alpha {
        return Ok(());
    }
    premultiply_rgba_inplace(&mut img.rgba, img.width, img.height)
}

pub fn premultiply_rgba_inplace(rgba: &mut [u8], width: u32, height: u32) -> MiaoResult<()> {
    if width == 0 || height == 0 || rgba.is_empty() || rgba.chunks_exact(4).all(|px| px[3] == 255) {
        return Ok(());
    }
    let mut img = FirImage::from_slice_u8(width, height, rgba, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("预乘 Alpha 视图构建失败: {e}")))?;
    MulDiv::new()
        .multiply_alpha_inplace(&mut img)
        .map_err(|e| MiaoError::DecodeFailed(format!("预乘 Alpha 计算失败: {e}")))?;
    Ok(())
}

pub fn encode_webp(img: &DecodedImage, quality: u8) -> Vec<u8> {
    webp::Encoder::from_rgba(&img.rgba, img.width, img.height)
        .encode(f32::from(quality.clamp(1, 100)))
        .to_vec()
}

/// 判断缩略图是否应采用无损 WebP（SVG / ICO 图标或小尺寸低色数透明 UI 切图，杜绝 YUV 4:2:0 红边发灰）。
pub fn should_use_lossless_webp(fmt: ImageFormat, img: &DecodedImage) -> bool {
    if matches!(fmt, ImageFormat::Svg | ImageFormat::Ico) {
        return true;
    }
    if !img.has_alpha || img.width > 1024 || img.height > 1024 {
        return false;
    }
    let px_count = (img.width as usize).saturating_mul(img.height as usize);
    if px_count == 0 {
        return false;
    }
    let step = (px_count / 4096).max(1);
    let mut has_transparent = false;
    let mut distinct = std::collections::HashSet::<u32>::with_capacity(200);
    for px in img.rgba.chunks_exact(4).step_by(step) {
        if px[3] < 255 {
            has_transparent = true;
        }
        if px[3] > 0 {
            let key = (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]);
            distinct.insert(key);
            if distinct.len() > 192 {
                return false;
            }
        }
    }
    has_transparent && distinct.len() <= 192
}

pub fn encode_webp_lossless(img: &DecodedImage) -> Vec<u8> {
    let encoder = webp::Encoder::from_rgba(&img.rgba, img.width, img.height);
    if let Ok(mut wcfg) = webp::WebPConfig::new() {
        wcfg.lossless = 1;
        wcfg.quality = 75.0;
        wcfg.method = 3;
        wcfg.alpha_compression = 1;
        if let Ok(mem) = encoder.encode_advanced(&wcfg) {
            return mem.to_vec();
        }
    }
    encoder.encode_lossless().to_vec()
}

pub fn encode_webp_for_thumb(fmt: ImageFormat, img: &DecodedImage, cfg: WebpThumbConfig) -> Vec<u8> {
    if should_use_lossless_webp(fmt, img) {
        encode_webp_lossless(img)
    } else {
        encode_webp_with_config(img, cfg)
    }
}

pub fn encode_webp_with_config(img: &DecodedImage, cfg: WebpThumbConfig) -> Vec<u8> {
    encode_webp_rgba_with_config(&img.rgba, img.width, img.height, cfg)
}

pub fn encode_webp_rgba_with_config(rgba: &[u8], width: u32, height: u32, cfg: WebpThumbConfig) -> Vec<u8> {
    let encoder = webp::Encoder::from_rgba(rgba, width, height);
    if let Ok(mut wcfg) = webp::WebPConfig::new() {
        wcfg.lossless = 0;
        wcfg.quality = cfg.quality.clamp(1.0, 100.0);
        wcfg.method = cfg.method.clamp(0, 6);
        wcfg.use_sharp_yuv = i32::from(cfg.use_sharp_yuv);
        wcfg.alpha_compression = 1;
        wcfg.alpha_quality = cfg.alpha_quality.clamp(0, 100);
        if let Ok(mem) = encoder.encode_advanced(&wcfg) {
            return mem.to_vec();
        }
    }
    encoder.encode(cfg.quality.clamp(1.0, 100.0)).to_vec()
}

#[cfg(test)]
#[path = "resize_tests.rs"]
mod tests;
